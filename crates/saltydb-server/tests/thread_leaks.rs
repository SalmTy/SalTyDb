//! Requests that share the server's threads: each is answered as it is alone
//! on a fresh server, whoever's request had the thread before it, however
//! that one ended, and whatever others ask at the same time.

#[path = "thread_leaks/after.rs"]
mod after;
#[allow(dead_code)]
#[path = "other_contexts/kit.rs"]
mod kit;
#[path = "thread_leaks/model.rs"]
mod model;
#[path = "thread_leaks/names.rs"]
mod names;
#[path = "thread_leaks/questions.rs"]
mod questions;
#[path = "thread_leaks/together.rs"]
mod together;
