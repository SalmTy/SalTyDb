//! Where another node's address leads, looked up off the caller's thread.
//!
//! A name lookup has no time limit of its own: the system's resolver waits
//! out its servers, and a name that has just gone (a node taken off the
//! network, whose name its network's resolver forgets; a resolver that
//! does not answer) took 16 s to fail in a container. Done on the thread
//! of a connection, every request to the node waited for it, however short
//! the connection's own time limit: a request whose search for a leader
//! is given 10 s answered after 16 (`Not sent: cannot resolve ...`).

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// A lookup of a `host:port` address.
pub(super) type Lookup = fn(&str) -> io::Result<SocketAddr>;

/// The system's lookup: the first address the name has.
pub(super) fn system_lookup(address: &str) -> io::Result<SocketAddr> {
    address.to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the name has no address"))
}

/// How long a lookup runs before another may begin beside it: the name may
/// answer again by then (a node back on its network), while the first
/// waits out its servers.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// Lookups of one name under way at once at most.
const MAX_ASKING: usize = 16;

/// Looks one node's address up off the callers' threads, keeping the
/// address it last led to.
pub(super) struct Resolver {
    address: String,
    lookup: Lookup,
    state: Mutex<State>,
    answered: Condvar,
}

#[derive(Default)]
struct State {
    /// The address the name last led to.
    last: Option<SocketAddr>,
    /// What the latest lookup that ended said, when it failed.
    failed: Option<String>,
    /// The number of the latest lookup whose answer was taken (a caller
    /// waits for one after those it saw; an answer older than the one
    /// taken is dropped).
    taken: u64,
    /// Lookups begun so far.
    begun: u64,
    /// Lookups under way, and when the latest of them began.
    asking: usize,
    latest: Option<Instant>,
}

impl Resolver {
    pub(super) fn new(address: &str, lookup: Lookup) -> Arc<Resolver> {
        Arc::new(Resolver { address: address.to_string(), lookup, state: Mutex::default(), answered: Condvar::new() })
    }

    /// The address to connect to, waited for `limit` at most. An address
    /// of numbers is taken as it is. A name is looked up on a thread of
    /// its own; callers meanwhile wait for that lookup, and another is
    /// begun only once it has run for `ASK_AGAIN_AFTER`. Not answered
    /// within `limit`, the address the name led to last is taken, and
    /// without one the node is not reached this time (the lookup goes on,
    /// and what it finds is there for the next caller).
    pub(super) fn resolve(self: &Arc<Self>, limit: Duration) -> io::Result<SocketAddr> {
        if let Ok(addr) = self.address.parse::<SocketAddr>() {
            return Ok(addr);
        }
        let deadline = Instant::now() + limit;
        let mut state = self.state.lock();
        let seen = state.taken;
        let stale = state.latest.is_none_or(|at| at.elapsed() >= ASK_AGAIN_AFTER);
        if state.asking == 0 || (stale && state.asking < MAX_ASKING) {
            state.begun += 1;
            let number = state.begun;
            let me = self.clone();
            let started = std::thread::Builder::new().name("saltydb-lookup".into()).spawn(move || {
                let found = (me.lookup)(&me.address);
                let mut state = me.state.lock();
                state.asking -= 1;
                if number > state.taken {
                    match found {
                        Ok(addr) => {
                            state.last = Some(addr);
                            state.failed = None;
                        }
                        Err(e) => state.failed = Some(e.to_string()),
                    }
                    state.taken = number;
                    me.answered.notify_all();
                }
            });
            match started {
                Ok(_) => {
                    state.asking += 1;
                    state.latest = Some(Instant::now());
                }
                Err(e) if state.last.is_none() => {
                    return Err(io::Error::other(format!(
                        "cannot resolve {}: no thread to look it up: {e}",
                        self.address
                    )))
                }
                Err(_) => {}
            }
        }
        while state.taken == seen {
            if self.answered.wait_until(&mut state, deadline).timed_out() {
                break;
            }
        }
        if state.taken != seen {
            if let Some(why) = &state.failed {
                return Err(io::Error::other(format!("cannot resolve {}: {why}", self.address)));
            }
        }
        state.last.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("cannot resolve {}: the lookup did not answer within {limit:?}", self.address),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "192.0.2.4:7101";

    fn stalled(_: &str) -> io::Result<SocketAddr> {
        std::thread::sleep(Duration::from_secs(3));
        Err(io::Error::other("Temporary failure in name resolution"))
    }

    fn found(_: &str) -> io::Result<SocketAddr> {
        Ok(AT.parse().unwrap())
    }

    /// A lookup that does not answer is waited for no longer than the
    /// limit: without an address found before, the node is not reached;
    /// with one, it is tried there.
    #[test]
    fn a_lookup_that_does_not_answer_is_waited_for_the_limit_only() {
        let r = Resolver::new("node-b:7101", stalled);
        let began = Instant::now();
        let e = r.resolve(Duration::from_millis(200)).unwrap_err();
        assert!(began.elapsed() < Duration::from_secs(1), "waited {:?}", began.elapsed());
        assert!(e.to_string().contains("did not answer"), "{e}");
        // Asked again meanwhile: the lookup under way is waited for, no
        // other is begun.
        let began = Instant::now();
        assert!(r.resolve(Duration::from_millis(200)).is_err());
        assert!(began.elapsed() < Duration::from_secs(1), "waited {:?}", began.elapsed());

        let r = Resolver::new("node-b:7101", found);
        assert_eq!(r.resolve(Duration::from_secs(5)).unwrap(), AT.parse().unwrap());
        // (The name stops answering: the address it led to is taken.)
        let r = Arc::new(Resolver {
            address: r.address.clone(),
            lookup: stalled,
            state: Mutex::new(State { last: Some(AT.parse().unwrap()), ..State::default() }),
            answered: Condvar::new(),
        });
        let began = Instant::now();
        assert_eq!(r.resolve(Duration::from_millis(200)).unwrap(), AT.parse().unwrap());
        assert!(began.elapsed() < Duration::from_secs(1), "waited {:?}", began.elapsed());
    }

    /// A lookup begun a second after one that does not answer is taken
    /// when it answers (a node back on its network: its name answers at
    /// once, while the first lookup waits out its servers), and the first
    /// one's answer, older, is dropped when it comes. (The first answers
    /// when it is told to, and the second is waited for as long as it takes:
    /// each runs on a new thread, which on a busy machine begins when it
    /// can, and one that began after more than the second it was given
    /// failed the test.)
    #[test]
    fn a_later_lookup_answers_for_one_that_stalls() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static STALLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        use std::sync::atomic::Ordering::SeqCst;
        let wait_until = |what: &str, is: &dyn Fn() -> bool| {
            let began = Instant::now();
            while !is() {
                assert!(began.elapsed() < Duration::from_secs(60), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        fn first_stalls(_: &str) -> io::Result<SocketAddr> {
            if CALLS.fetch_add(1, SeqCst) == 0 {
                while STALLS.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Err(io::Error::other("Temporary failure in name resolution"));
            }
            Ok(AT.parse().unwrap())
        }
        let r = Resolver::new("node-b:7101", first_stalls);
        assert!(r.resolve(Duration::from_millis(200)).is_err());
        wait_until("the first lookup did not begin", &|| CALLS.load(SeqCst) == 1);
        std::thread::sleep(ASK_AGAIN_AFTER);
        assert_eq!(r.resolve(Duration::from_secs(60)).unwrap(), AT.parse().unwrap());
        // (The first answers last, and changes nothing.)
        assert_eq!(r.state.lock().asking, 1, "the first has answered");
        STALLS.store(false, SeqCst);
        wait_until("the first lookup did not end", &|| r.state.lock().asking == 0);
        assert_eq!(CALLS.load(SeqCst), 2);
        assert!(r.state.lock().failed.is_none(), "the older answer was taken");
        assert_eq!(r.resolve(Duration::ZERO).unwrap(), AT.parse().unwrap());
    }

    /// A lookup that answers in time is what is used, and a name that
    /// fails is said to; an address of numbers is not looked up.
    #[test]
    fn a_lookup_that_answers_is_used() {
        fn gone(_: &str) -> io::Result<SocketAddr> {
            Err(io::Error::other("no such name"))
        }
        let r = Resolver::new("node-b:7101", gone);
        assert!(r.resolve(Duration::from_secs(5)).unwrap_err().to_string().contains("no such name"));
        let r = Resolver::new("127.0.0.1:7", stalled);
        let began = Instant::now();
        assert_eq!(r.resolve(Duration::ZERO).unwrap(), "127.0.0.1:7".parse().unwrap());
        assert!(began.elapsed() < Duration::from_millis(500));
    }
}
