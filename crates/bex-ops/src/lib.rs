//! File operations: copy, move, delete, rename, new. Queue, progress, conflicts, undo.
//!
//! Everything goes through one [`Engine`]. [`Engine::start`] takes a [`Request`] and returns a [`Job`] at once; the
//! work happens on threads that exist only while there is some. The UI polls [`Job::status`] while a job is on screen
//! and hears of everything else through [`Engine::on_change`].
//!
//! ```
//! # use std::sync::Arc;
//! # use bex_core::{backend::Backends, location::Scheme, testing::{MemBackend, at}};
//! # use bex_ops::*;
//! # let disk = MemBackend::new();
//! # disk.add_file(&at(r"C:\in\report.pdf"), "new");
//! # disk.add_file(&at(r"D:\out\report.pdf"), "old");
//! # let backends = Backends::new();
//! # let everywhere = Arc::new(disk.clone());
//! # backends.register(Scheme::Local, move |_, _| Ok(everywhere.clone()));
//! # let services = bex_platform::Services::fallback();
//! let engine = Engine::new(Setup::new(backends, &services, None));
//! let job = engine.start(Request::copy([at(r"C:\in\report.pdf")], at(r"D:\out")));
//!
//! // Later, when `on_change` has said that something needs an answer:
//! # job.wait_for(std::time::Duration::from_secs(10));
//! for question in job.questions() {
//!     if let Ask::Conflict(_) = question.ask {
//!         job.answer(question.id, Answer::KeepBoth);
//!     }
//! }
//! assert_eq!(job.wait().results, [at(r"D:\out\report (2).pdf")]);
//! ```
//!
//! # How it works
//!
//! - **Work starts with the first item found.** The totals grow while folders are still being looked through.
//! - **Conflicts and errors are found by trying**, never by checking first: between a check and the act anything can
//!   happen. An item with a question is put aside, and the job goes on without it.
//! - **Nothing is replaced until its replacement is complete**, and a folder never replaces a file or the other way
//!   round. Half a file never has its final name: it disappears by itself when the copy ends early, also when Bex is
//!   killed or the server goes away.
//! - **"Replace all" is about what was there before.** Two items of one job that want the same name are both kept.
//! - **An answer is about what the person saw.** If the file that was to be replaced has changed since, the question
//!   comes again, also after "Replace all" and "Replace older files". Those are rules only for files that were in no
//!   question yet. "Skip" and "Keep both" touch nothing that is there, and into a place that is free by now the file
//!   simply goes, so nobody is asked about these.
//! - **Links are copied and deleted as links.** What they lead to is never touched.
//! - **Every step is written to a journal** ([`Engine::undo`]), and an undo is a job as well.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

mod engine;
mod eta;
mod job;
mod journal;
mod names;
mod pool;
mod request;
mod there;
mod transfer;
mod turns;
mod undo;
mod work;

pub use engine::{Engine, External, Overview, Setup, Undo};
pub use job::{About, Job, JobId, Phase, Status};
pub use names::{copy_of, numbered};
pub use pool::Lanes;
pub use request::{
    Age, Answer, Ask, Conflict, Direction, JobKind, NoUndo, OnConflict, OnError, Outcome, Problem,
    ProblemKind, Question, QuestionId, Request, Source, Undoable, is_whole_drive,
};
