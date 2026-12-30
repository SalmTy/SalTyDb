//! A thread that does one work after another shows none of them anything of
//! the one before: what the engine keeps on a thread, and what each kind of
//! work leaves there.

#[path = "thread_leaks/aliases.rs"]
mod aliases;
#[path = "thread_leaks/faults.rs"]
mod faults;
#[path = "thread_leaks/keys.rs"]
mod keys;
#[path = "thread_leaks/kit.rs"]
mod kit;
#[path = "thread_leaks/links.rs"]
mod links;
#[path = "thread_leaks/random.rs"]
mod random;
#[path = "thread_leaks/rights.rs"]
mod rights;
