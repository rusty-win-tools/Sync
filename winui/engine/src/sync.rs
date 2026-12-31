#[path = r"..\..\..\src\engine.rs"]
mod classic_engine;
#[path = r"..\..\..\src\guard.rs"]
pub mod guard;
#[path = r"..\..\..\src\jobs.rs"]
pub mod jobs;
#[path = r"..\..\..\src\runner.rs"]
pub mod runner;
pub mod schedule;

pub mod engine {
    use super::{
        classic_engine,
        jobs::{Catalog, Job},
        schedule,
    };
    use anyhow::{Result, ensure};
    use std::path::Path;

    pub use super::classic_engine::{
        Action, Entry, Monitor, Review, Summary, apply_review, review,
    };

    // The shared serial worker calls this on every automatic tick. An approval
    // for a local folder must not follow a drive letter onto a mapped share.
    pub fn poll(dir: &Path, job: &Job, monitor: &Monitor) -> Result<Summary> {
        schedule::eligible(job)?;
        ensure!(
            Catalog::load(dir)?.get(job.id) == Some(job),
            "Scheduled job settings changed. Review and approve them again."
        );
        classic_engine::poll(dir, job, monitor)
    }
}

// The underlying worker posts repaint requests when the local activity log changes.
extern crate self as pulse_ui;
pub use activity as egui;

pub mod activity {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    #[derive(Clone, Default)]
    pub struct Context(Arc<AtomicU64>);

    impl Context {
        pub fn request_repaint(&self) {
            self.0.fetch_add(1, Ordering::Release);
        }
        pub fn revision(&self) -> u64 {
            self.0.load(Ordering::Acquire)
        }
    }
}

pub fn bytes(size: u64) -> String {
    if size < 1024 {
        return format!("{size} B");
    }
    let mut amount = size as f64;
    let mut unit = "B";
    for name in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if amount < 1024.0 {
            break;
        }
        amount /= 1024.0;
        unit = name;
    }
    format!("{amount:.1} {unit}")
}
