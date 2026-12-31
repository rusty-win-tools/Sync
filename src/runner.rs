use crate::{
    engine::{self, Monitor, Review, Summary},
    guard,
    jobs::{self, Job},
};
use anyhow::{Context, Result, ensure};
use pulse_ui::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const LOG_LIMIT: usize = 4 * 1024 * 1024;
const LOG_ROWS: usize = 300;

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub time: String,
    pub task: String,
    pub detail: String,
    pub failed: bool,
}

#[derive(Clone)]
pub struct Running {
    pub id: u64,
    pub task: String,
    pub monitor: Monitor,
}

impl Running {
    pub fn cancel(&self) {
        self.monitor.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default, Clone)]
pub struct Status {
    pub running: Option<Running>,
    pub timers: BTreeMap<u64, Instant>,
    pub logs: Arc<VecDeque<Record>>,
    pub log_error: Option<String>,
}

pub enum Request {
    Draft(Vec<PathBuf>),
    Review(Job),
    Apply(Box<Review>, bool),
    Pause(Option<u64>),
    Tick(Job),
    Quit,
}

pub enum Outcome {
    Draft(Job),
    Reviewed(Box<Review>),
    Applied(u64, Summary, bool),
}

struct Worker {
    dir: PathBuf,
    status: Arc<Mutex<Status>>,
    timers: BTreeMap<u64, (Job, Instant)>,
    logs: VecDeque<Record>,
    ctx: egui::Context,
}

impl Worker {
    fn arm(&mut self, job: Job) {
        let next = Instant::now() + Duration::from_secs(job.interval);
        self.timers.insert(job.id, (job, next));
    }

    fn independent(&self, job: &Job) -> Result<()> {
        if self.timers.is_empty() {
            return Ok(());
        }
        let roots = guard::check_pair(job.root(0), job.root(1))?;
        for (other, _) in self.timers.values() {
            let active = guard::check_pair(other.root(0), other.root(1))?;
            ensure!(
                !active.iter().any(|a| roots.iter().any(|r| r.overlaps(a))),
                "Pause “{}” first: continuous jobs cannot share or nest folders",
                other.name
            );
        }
        Ok(())
    }

    fn finish(&mut self, task: String, detail: String, failed: bool) {
        self.logs.push_front(Record {
            time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            task,
            detail: detail.chars().take(4096).collect(),
            failed,
        });
        self.logs.truncate(LOG_ROWS);
        let error = jobs::write_json(&self.dir.join("activity.json"), &self.logs, LOG_LIMIT).err();
        let mut status = self.status.lock().unwrap();
        status.running = None;
        status.logs = Arc::new(self.logs.clone());
        status.timers = self
            .timers
            .iter()
            .map(|(id, (_, due))| (*id, *due))
            .collect();
        if let Some(error) = error {
            status.log_error = Some(format!("Cannot save activity: {error:#}"));
        }
    }

    fn execute(&mut self, request: Request, monitor: &Monitor) -> Result<Outcome> {
        match request {
            Request::Draft(paths) => Ok(Outcome::Draft(Job::from_drop(&paths)?)),
            Request::Review(job) => {
                self.timers.remove(&job.id);
                Ok(Outcome::Reviewed(Box::new(engine::review(
                    &self.dir, &job, monitor,
                )?)))
            }
            Request::Apply(review, watch) => {
                let job = review.plan.job.clone();
                self.timers.remove(&job.id);
                if watch {
                    ensure!(
                        review.summary().conflicts == 0 && review.omitted.is_empty(),
                        "Resolve all conflicts and include every planned copy before enabling continuous sync"
                    );
                }
                self.independent(&job)?;
                let summary = engine::apply_review(&self.dir, *review, monitor)?;
                let id = job.id;
                if watch {
                    self.arm(job);
                }
                Ok(Outcome::Applied(id, summary, watch))
            }
            Request::Tick(job) => {
                let id = job.id;
                self.timers.remove(&id);
                let summary = engine::poll(&self.dir, &job, monitor)?;
                self.arm(job);
                Ok(Outcome::Applied(id, summary, true))
            }
            Request::Pause(_) | Request::Quit => unreachable!(),
        }
    }

    fn next(&self, queue: &mpsc::Receiver<Request>) -> Request {
        if let Some((job, next)) = self.timers.values().min_by_key(|(_, due)| *due) {
            match queue.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => Request::Tick(job.clone()),
                Err(mpsc::RecvTimeoutError::Disconnected) => Request::Quit,
            }
        } else {
            queue.recv().unwrap_or(Request::Quit)
        }
    }

    fn run(
        mut self,
        queue: mpsc::Receiver<Request>,
        done: mpsc::Sender<Result<Outcome>>,
        closing: Arc<AtomicBool>,
    ) {
        loop {
            let request = self.next(&queue);
            let automatic = matches!(request, Request::Tick(_));
            let (id, task) = match &request {
                Request::Quit => break,
                Request::Pause(id) => {
                    let name = id
                        .and_then(|k| self.timers.get(&k))
                        .map(|(job, _)| job.name.clone());
                    if let Some(id) = id {
                        self.timers.remove(id);
                    } else {
                        self.timers.clear();
                    }
                    self.finish(
                        "Continuous sync paused".into(),
                        name.unwrap_or_else(|| {
                            if id.is_none() {
                                "All jobs"
                            } else {
                                "Job stopped"
                            }
                            .into()
                        }),
                        false,
                    );
                    self.ctx.request_repaint();
                    continue;
                }
                Request::Review(job) => (job.id, format!("Review · {}", job.name)),
                Request::Draft(_) => (0, "Check dropped folders".into()),
                Request::Apply(review, _) => (
                    review.plan.job.id,
                    format!("Apply · {}", review.plan.job.name),
                ),
                Request::Tick(job) => (job.id, format!("Continuous · {}", job.name)),
            };
            let monitor = Monitor::default();
            self.status.lock().unwrap().running = Some(Running {
                id,
                task: task.clone(),
                monitor: monitor.clone(),
            });
            if closing.load(Ordering::Relaxed) {
                break;
            }
            self.ctx.request_repaint();
            let result = self.execute(request, &monitor);
            let detail = match &result {
                Ok(Outcome::Draft(_)) => "Draft prepared. No job saved or started".into(),
                Ok(Outcome::Reviewed(plan)) => format!("Dry run · {}", plan.summary().describe()),
                Ok(Outcome::Applied(_, summary, watch)) => format!(
                    "{} · {}",
                    summary.describe(),
                    if *watch { "Watching" } else { "Complete" }
                ),
                Err(error) => {
                    let progress = monitor.progress.lock().unwrap();
                    format!(
                        "{}{} · {} changes completed",
                        if automatic { "Paused: " } else { "" },
                        format_args!("{error:#}"),
                        progress.done
                    )
                }
            };
            self.finish(task, detail, result.is_err());
            if !automatic && done.send(result).is_err() {
                break;
            }
            self.ctx.request_repaint();
        }
    }
}

pub struct Runner {
    queue: mpsc::Sender<Request>,
    results: mpsc::Receiver<Result<Outcome>>,
    status: Arc<Mutex<Status>>,
    closing: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
    pub pending: bool,
}

impl Runner {
    pub fn start(dir: &Path, ctx: &egui::Context) -> Result<Self> {
        let (tx, queue) = mpsc::channel();
        let (done, results) = mpsc::channel();
        let log = jobs::read_json::<VecDeque<Record>>(&dir.join("activity.json"), LOG_LIMIT);
        let log_error = log
            .as_ref()
            .err()
            .map(|e| format!("Could not load old activity: {e:#}"));
        let logs = log.unwrap_or_default().unwrap_or_default();
        let status = Arc::new(Mutex::new(Status {
            logs: Arc::new(logs.clone()),
            log_error,
            ..Default::default()
        }));
        let worker = Worker {
            dir: dir.to_owned(),
            status: status.clone(),
            timers: BTreeMap::new(),
            logs,
            ctx: ctx.clone(),
        };
        let closing = Arc::new(AtomicBool::new(false));
        let flag = closing.clone();
        let join = thread::Builder::new()
            .name("Rusty Sync".into())
            .spawn(move || worker.run(queue, done, flag))?;
        Ok(Self {
            queue: tx,
            results,
            status,
            closing,
            join: Some(join),
            pending: false,
        })
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn submit(&mut self, request: Request) -> Result<()> {
        ensure!(!self.pending, "Wait for the current request");
        self.queue
            .send(request)
            .ok()
            .context("Worker has stopped")?;
        self.pending = true;
        Ok(())
    }

    pub fn pause(&self, id: Option<u64>) {
        if let Some(work) = self.status().running
            && id.is_none_or(|id| id == work.id)
        {
            work.cancel();
        }
        let _ = self.queue.send(Request::Pause(id));
    }

    pub fn take(&mut self) -> Option<Result<Outcome>> {
        if !self.pending {
            return None;
        }
        let result = match self.results.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Worker stopped. Reopen Sync"))
            }
        };
        self.pending = false;
        Some(result)
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        if let Some(work) = self.status().running {
            work.cancel();
        }
        let _ = self.queue.send(Request::Quit);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
