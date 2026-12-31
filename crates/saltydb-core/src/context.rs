//! What a piece of work is, wherever it runs: carried from the thread that
//! has it to the thread that does part of it.
//!
//! A request's cancellation token, the snapshot its reads are at, where it
//! reads (a replica or the leader) and the user it acts for live in
//! thread-locals. Work moves between threads (shard executors, the parts of
//! a scan or a kernel, a batch's readers, a response's writer), and every
//! such hop carried over what its author thought of: a query on a shard's
//! worker could not be cancelled, a kernel's part read outside the query's
//! snapshot, a write on a worker was logged as nobody's (architecture A4).
//! A hop takes all of it with [`Carried::capture`] where the work comes from
//! and [`Carried::run`] where it is done; `par::spawn` and
//! `ShardExecutor::run` do, so work handed over through them needs nothing
//! more.

/// The context of the calling thread's work.
pub struct Carried {
    token: Option<crate::cancel::Token>,
    read_at: crate::cube::ReadAt,
    pin: Option<crate::ReadPin>,
    user: Option<crate::audit::Actor>,
    /// Where the errors of the cluster it meets are written down.
    unreached: Option<crate::unreached::Unreached>,
    /// Where the work stands to the router of its thread (the router
    /// itself stays there: see `rules::Hop`).
    hop: crate::rules::Hop,
    /// The thread's router, where it can be shared: asked on the other
    /// thread as it is here. (It stayed behind: a query of a clustered
    /// database whose cells were worked out on the pool's threads read
    /// this node's copy of cubes that other nodes hold.)
    router: Option<std::sync::Arc<dyn crate::rules::CellRouter + Send + Sync>>,
    /// Whether it is part of working out the aliases rules give, whose
    /// names are looked up without them (see `CubeRules::published_at`).
    aliases: bool,
    /// What it is within that other work may wait for.
    in_hand: crate::rules::InHand,
    /// The thread the work is on.
    of: std::thread::ThreadId,
}

impl Carried {
    /// What the calling thread's work is.
    pub fn capture() -> Carried {
        Carried {
            token: crate::cancel::current(),
            read_at: crate::cube::snapshot_entries(),
            pin: crate::ReadPin::current(),
            user: crate::audit::carried(),
            unreached: crate::unreached::current(),
            hop: crate::rules::hop_from_here(),
            router: crate::rules::router_to_carry(),
            aliases: crate::rules::working_out_aliases(),
            in_hand: crate::rules::InHand::here(),
            of: std::thread::current().id(),
        }
    }

    /// Runs `f` as part of that work: cancelled with it, reading at its
    /// snapshot and where it reads, acting for its user. What the thread
    /// was doing before is put back afterwards.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        let Carried { token, read_at, pin, user, unreached, hop, router, aliases, in_hand, of } = self;
        // (Under the router, the work is this thread's own: `Hop::Here`.)
        let f = move || match router {
            Some(router) => crate::rules::hopped(crate::rules::Hop::Here, || {
                crate::rules::with_router(&*router, || crate::rules::with_remote_memo(f))
            }),
            // (A part done by its caller after all has the caller's router.)
            None if of == std::thread::current().id() => crate::rules::hopped(hop, f),
            None => crate::rules::without_router(|| crate::rules::hopped(hop, f)),
        };
        let _in_hand = in_hand.installed();
        let _token = crate::cancel::installed(token);
        let _unreached = crate::unreached::install(unreached);
        // (Each as the work has it, also where it has none: what the thread
        // had of another's was left in place then.)
        let _user = crate::audit::installed(user);
        let _read_at = crate::cube::reading_at(read_at);
        let _pin = crate::ReadPin::installed(pin);
        crate::rules::as_working_out_aliases(aliases, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hop takes the token and the user with it, and leaves the other
    /// thread as it was.
    #[test]
    fn a_hop_carries_the_work_and_gives_the_thread_back() {
        let token = crate::cancel::Token::default();
        let previous = crate::cancel::install(Some(token.clone()));
        let carried = crate::audit::act_as("rowan", Carried::capture);
        crate::cancel::install(previous);
        std::thread::spawn(move || {
            assert!(crate::cancel::current().is_none() && crate::audit::acting().is_none());
            let (cancelled, user) = carried.run(|| {
                token.cancel();
                (crate::cancel::check().is_err(), crate::audit::acting())
            });
            assert!(cancelled);
            assert_eq!(user.as_deref(), Some("rowan"));
            assert!(crate::cancel::current().is_none() && crate::audit::acting().is_none());
        })
        .join()
        .unwrap();
    }

    /// Work that panics on a thread that goes on (a pool's worker catches
    /// it) leaves the thread as it was: no token, user, pin or snapshot of
    /// that work stays on it for the next (its writes logged for the user
    /// before, its reads at a snapshot it held for good).
    #[test]
    fn work_that_panics_gives_the_thread_back() {
        let carried = Carried {
            token: Some(crate::cancel::Token::default()),
            read_at: vec![(0, 7, None)],
            pin: Some(crate::ReadPin::default()),
            user: Some(crate::audit::Actor { user: "rowan".into(), by: Some("sorrel".into()) }),
            unreached: Some(Default::default()),
            hop: crate::rules::hop_from_here(),
            router: None,
            in_hand: Default::default(),
            aliases: true,
            of: std::thread::current().id(),
        };
        std::thread::spawn(move || {
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                carried.run(|| {
                    assert!(crate::audit::acting().is_some() && crate::ReadPin::current().is_some());
                    assert_eq!(crate::cube::snapshot_entries().len(), 1);
                    panic!("the work fails")
                })
            }));
            assert!(panicked.is_err());
            assert!(crate::cancel::current().is_none(), "the token stayed");
            assert!(crate::audit::acting().is_none(), "the user stayed");
            assert!(crate::ReadPin::current().is_none(), "the pin stayed");
            assert!(crate::unreached::current().is_none(), "where its errors go stayed");
            assert!(crate::cube::snapshot_entries().is_empty(), "the snapshot stayed");
        })
        .join()
        .unwrap();
    }
}
