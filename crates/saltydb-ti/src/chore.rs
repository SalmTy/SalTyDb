//! A chore's run: its tasks' processes in order.

use saltydb_core::database::Database;
use saltydb_core::error::Result;

use crate::process::ParamValue;
use crate::run::{self, Env, Outcome};
use crate::Chore;

/// The outcome of one task.
#[derive(Debug, Clone)]
pub struct TaskOutcome {
    pub process: String,
    /// `None` when the task's process does not exist.
    pub outcome: Option<Outcome>,
}

impl TaskOutcome {
    /// Whether the task makes the chore end "with errors" (everything but
    /// a clean run or `ProcessQuit`).
    pub fn failed(&self) -> bool {
        match &self.outcome {
            None => true,
            Some(o) => !matches!(o.status, run::Status::CompletedSuccessfully | run::Status::QuitCalled),
        }
    }
}

/// Runs a chore's tasks in order. Like the reference server, every task
/// runs even when an earlier one fails, and a task's `ProcessError` keeps
/// its changes (only `ProcessRollback` undoes them). Each task commits when
/// it ends; `SingleCommit` and `MultipleCommit` differ only in isolation.
pub fn execute_chore(db: &Database, chore: &Chore, env: &Env) -> Result<Vec<TaskOutcome>> {
    let mut out = Vec::with_capacity(chore.tasks.len());
    for task in &chore.tasks {
        saltydb_core::cancel::check()?;
        let model = db.model();
        let Ok(process) = model.process(&task.process).map(|p| (**p).clone()) else {
            out.push(TaskOutcome { process: task.process.clone(), outcome: None });
            continue;
        };
        let args: Vec<(String, ParamValue)> = task
            .parameters
            .iter()
            .filter(|(n, _)| process.parameters.iter().any(|p| p.name.eq_ignore_ascii_case(n)))
            .cloned()
            .collect();
        let outcome = match run::execute_in_chore(db, &process, &args, env) {
            // (Its commit did not reach the cluster: the task's failure, and
            // the next is run as after any other.)
            Err(e) if e.of_the_cluster() => run::not_committed(&process.name, &e),
            outcome => outcome?,
        };
        out.push(TaskOutcome { process: task.process.clone(), outcome: Some(outcome) });
    }
    Ok(out)
}
