mod recovery;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local};
use rusty_sync_engine::{
    activity, bytes,
    engine::{Action, Entry, Review},
    guard,
    jobs::{Catalog, Job},
    runner::{Outcome, Request, Runner},
    schedule,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Instant,
};

const PAGE: usize = 100;

#[derive(Default)]
pub struct Engine {
    workspace: Option<Workspace>,
}

struct Workspace {
    dir: PathBuf,
    catalog: Catalog,
    runner: Runner,
    activity: activity::Context,
    review: Option<Box<Review>>,
    revision: u64,
    version: Option<recovery::Version>,
    recovery_token: u64,
    recovery: Option<recovery::CopyTask>,
    _lease: File,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Filter {
    query: String,
    category: String,
    offset: usize,
}

fn folder(root: &Path) -> Result<()> {
    ensure!(
        crate::store::local(root) && root.parent().is_some(),
        "Choose a local or mapped drive folder, not a drive root or server address."
    );
    guard::validate(root)
}

fn draft(r: &Value) -> Result<Job> {
    let paths: Vec<PathBuf> = Vec::deserialize(&r["paths"])?;
    ensure!(
        (1..=2).contains(&paths.len()),
        "Choose one or two existing local folders."
    );
    for path in &paths {
        folder(path)?;
        schedule::local(path)?;
    }
    Job::from_drop(&paths)
}

fn validate_roots(job: &Job) -> Result<()> {
    job.validate()?;
    folder(job.root(0))?;
    folder(job.root(1))
}

fn job_id(r: &Value) -> Result<u64> {
    r["id"].as_u64().context("Select a job first.")
}

fn evidence(item: &Option<Entry>) -> Value {
    let Some(item) = item else { return Value::Null };
    let date = DateTime::<Local>::from(item.modified);
    json!({"size":if item.dir() {"Folder".into()} else {bytes(item.size)},
        "hash":item.hash,"modified":date.format("%Y-%m-%d %H:%M:%S").to_string()})
}

fn row(review: &Review, index: usize) -> Value {
    let item = &review.plan.rows[index];
    let mode = review.plan.job.mode;
    let skipped = review.omitted.contains(&index);
    let label = if skipped {
        "Skip once"
    } else {
        match item.action {
            Action::Add(0) => "Add →",
            Action::Add(_) => "← Add",
            Action::Update(0) => "Update →",
            Action::Update(_) => "← Update",
            Action::Keep => "Keep right",
            Action::Conflict(_) => match review.source(index) {
                Some(0) => "Use left →",
                Some(_) => "← Use right",
                None => "Conflict",
            },
        }
    };
    let reason = match item.action {
        Action::Conflict(reason) => Some(reason),
        Action::Keep => Some("Right-only item. No changes will be made."),
        _ => None,
    };
    json!({
        "index":index,"path":item.path,"label":label,"reason":reason,
        "left":evidence(&item.sides[0]),"right":evidence(&item.sides[1]),
        "canLeft":item.can_use(0,mode),"canRight":item.can_use(1,mode),
        "conflict":matches!(item.action,Action::Conflict(_)),
        "optional":item.optional(),"omitted":skipped
    })
}

fn view(review: &Review, revision: u64, filter: Filter) -> Result<Value> {
    ensure!(filter.query.len() <= 2048, "Use a shorter path filter.");
    let query = filter.query.trim().to_lowercase();
    let mut indices = Vec::new();
    let mut directions = [0usize; 2];
    for (index, item) in review.plan.rows.iter().enumerate() {
        let source = review.source(index);
        if let Some(side) = source {
            directions[side] += 1;
        }
        let include = match filter.category.as_str() {
            "" | "All" => true,
            "Copies" => source.is_some(),
            "Conflicts" => matches!(item.action, Action::Conflict(_)),
            "Unresolved" => source.is_none() && matches!(item.action, Action::Conflict(_)),
            "Kept" => item.action == Action::Keep || review.omitted.contains(&index),
            _ => bail!("Unknown filter."),
        };
        if include && (query.is_empty() || item.path.to_lowercase().contains(&query)) {
            indices.push(index);
        }
    }
    let start = filter.offset.min(indices.len().saturating_sub(1)) / PAGE * PAGE;
    let items = indices
        .iter()
        .skip(start)
        .take(PAGE)
        .map(|i| row(review, *i))
        .collect::<Vec<_>>();
    let plan = &review.plan;
    let summary = review.summary();
    Ok(json!({
        "revision":revision,"job":plan.job,"first":plan.first,"mode":plan.job.mode.label(),
        "local":schedule::eligible(&plan.job).is_ok(),
        "summary":summary.describe(),"changes":summary.count(),"unresolved":summary.conflicts,
        "toRight":directions[0],"toLeft":directions[1],"resolved":review.choices.len(),
        "omitted":review.omitted.len(),"equal":plan.equal,"excluded":plan.skipped,
        "total":plan.rows.len(),"visible":indices.len(),"offset":start,"page":PAGE,"items":items
    }))
}

fn choose(review: &mut Review, r: &Value) -> Result<()> {
    let index = usize::try_from(r["index"].as_u64().context("Select a row.")?)?;
    let item = review
        .plan
        .rows
        .get(index)
        .context("This item is no longer in the plan.")?;
    let choice = r["choice"].as_str().context("Choose an action.")?;
    match choice {
        "left" | "right" => {
            let side = usize::from(choice == "right");
            ensure!(
                item.can_use(side, review.plan.job.mode),
                "Cannot use that side for this conflict."
            );
            review.choices.insert(index, side);
        }
        "skip" if matches!(item.action, Action::Conflict(_)) => {
            review.choices.remove(&index);
        }
        "omit" if item.optional() => {
            review.omitted.insert(index);
        }
        "include" if item.optional() => {
            review.omitted.remove(&index);
        }
        _ => bail!("That action is not available for this change."),
    }
    Ok(())
}

impl Workspace {
    fn open(dir: PathBuf) -> Result<Self> {
        let lease = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("preview.lock"))?;
        lease
            .try_lock()
            .context("Use the first Sync preview window to manage jobs.")?;
        let catalog = Catalog::load(&dir)?;
        let activity = activity::Context::default();
        let runner = Runner::start(&dir, &activity)?;
        Ok(Self {
            dir,
            catalog,
            runner,
            activity,
            review: None,
            revision: 0,
            version: None,
            recovery_token: 0,
            recovery: None,
            _lease: lease,
        })
    }

    fn current(&self, r: &Value) -> Result<&Review> {
        let review = self
            .review
            .as_deref()
            .context("Review changes before applying.")?;
        ensure!(
            r["revision"] == self.revision && job_id(r)? == review.plan.job.id,
            "The plan changed. Check the current comparison first."
        );
        Ok(review)
    }

    fn unchanged(&self) -> Result<()> {
        ensure!(
            Catalog::load(&self.dir)? == self.catalog,
            "The job catalog changed in another process. Reopen the preview."
        );
        Ok(())
    }

    fn paused(&self, id: u64) -> Result<()> {
        ensure!(
            !self.runner.status().timers.contains_key(&id),
            "Pause this job before continuing."
        );
        Ok(())
    }

    fn submit_review(&mut self, id: u64) -> Result<()> {
        self.unchanged()?;
        let job = self.catalog.get(id).context("Choose an existing job.")?;
        validate_roots(job)?;
        self.runner.submit(Request::Review(job.clone()))?;
        self.review = None;
        self.revision += 1;
        Ok(())
    }

    fn apply(&mut self, r: &Value) -> Result<()> {
        ensure!(r["confirmed"] == true, "Confirm this reviewed run.");
        let review = self.current(r)?;
        let job = &review.plan.job;
        self.paused(job.id)?;
        self.unchanged()?;
        ensure!(
            self.catalog.get(job.id) == Some(job),
            "Job edited. Review the new folder pair first."
        );
        let summary = review.summary();
        ensure!(
            r["changes"] == summary.count(),
            "Copy count changed. Check the plan again."
        );
        let watch = r["watch"] == true;
        if watch {
            ensure!(
                r["approvedInterval"] == job.interval,
                "Confirm the watch interval and future additions and updates."
            );
            ensure!(
                summary.conflicts == 0 && review.omitted.is_empty(),
                "Resolve all conflicts and include skipped copies before watching."
            );
            schedule::eligible(job)?;
        }
        for id in self.runner.status().timers.keys() {
            // The worker checks for overlapping roots before any manual write.
            schedule::eligible(self.catalog.get(*id).context("Unknown watched job.")?)?;
        }
        self.runner.submit(Request::Apply(
            self.review.take().context("No active review.")?,
            watch,
        ))?;
        self.revision += 1;
        Ok(())
    }

    fn schedules(&self) -> Value {
        let status = self.runner.status();
        let now = Instant::now();
        let timers = status
            .timers
            .iter()
            .map(|(id, due)| {
                json!({
                    "id":id, "seconds":due.saturating_duration_since(now).as_millis().div_ceil(1000)
                })
            })
            .collect::<Vec<_>>();
        let active = status
            .running
            .as_ref()
            .filter(|work| status.timers.contains_key(&work.id))
            .map(|work| {
                let progress = work.monitor.progress.lock().unwrap();
                json!({"id":work.id,"task":work.task,"action":progress.action,
                "done":progress.done,"total":progress.total,"bytes":bytes(progress.bytes)})
            });
        json!({"timers":timers,"active":active,"revision":self.activity.revision(),"latest":status.logs.front(),
            "instance":std::process::id()})
    }

    fn poll(&mut self) -> Result<Value> {
        if let Some(task) = &mut self.recovery {
            let Some(result) = task.poll() else {
                return Ok(task.progress());
            };
            self.recovery = None;
            return result;
        }
        if let Some(outcome) = self.runner.take() {
            return match outcome? {
                Outcome::Reviewed(plan) => {
                    self.revision += 1;
                    let data = view(&plan, self.revision, Filter::default())?;
                    self.review = Some(plan);
                    Ok(json!({"stage":"reviewed","view":data}))
                }
                Outcome::Applied(id, summary, watching) => Ok(
                    json!({"stage":"applied","id":id,"summary":summary.describe(),"watching":watching}),
                ),
                Outcome::Draft(_) => bail!("Unexpected worker response."),
            };
        }
        if !self.runner.pending {
            return Ok(json!({"stage":"idle"}));
        }
        let Some(running) = self.runner.status().running else {
            return Ok(json!({"stage":"queued"}));
        };
        let progress = running.monitor.progress.lock().unwrap();
        Ok(
            json!({"stage":"running","task":running.task,"action":progress.action,
            "bytes":bytes(progress.bytes),"entries":progress.entries,"done":progress.done,"total":progress.total}),
        )
    }

    fn handle(&mut self, r: &Value, op: &str) -> Result<Value> {
        match op {
            "jobs" => return Ok(json!(self.catalog.jobs)),
            "schedules" => return Ok(self.schedules()),
            "pause" => {
                let id = if r["all"] == true {
                    None
                } else {
                    Some(job_id(r)?)
                };
                if let Some(id) = id {
                    self.catalog.get(id).context("Unknown job.")?;
                }
                ensure!(!self.runner.pending, "Cancel the manual task first.");
                self.runner.pause(id);
                return Ok(Value::Null);
            }
            "activity" => {
                let status = self.runner.status();
                return Ok(
                    json!({"rows":*status.logs,"error":status.log_error,"revision":self.activity.revision()}),
                );
            }
            "poll" => return self.poll(),
            "cancel" => {
                if let Some(copy) = &self.recovery {
                    copy.cancel();
                }
                if let Some(work) = self.runner.status().running {
                    work.cancel();
                }
                return Ok(Value::Null);
            }
            "discardVersion" => {
                if r["token"] == self.recovery_token {
                    self.version = None;
                }
                return Ok(Value::Null);
            }
            _ => ensure!(
                self.recovery.is_none()
                    && !self.runner.pending
                    && (matches!(op, "view" | "choose") || self.runner.status().running.is_none()),
                "Wait for the current task or cancel it."
            ),
        }
        if op != "recover" {
            self.version = None;
        }
        match op {
            "version" => {
                ensure!(
                    self.runner.status().timers.is_empty(),
                    "Pause all jobs before recovering a version."
                );
                self.unchanged()?;
                let job = self
                    .catalog
                    .get(job_id(r)?)
                    .context("Choose a saved job.")?;
                self.recovery_token += 1;
                let version = recovery::Version::review(&self.dir, job, r, self.recovery_token)?;
                let reply = version.approval.clone();
                self.version = Some(version);
                return Ok(reply);
            }
            "recover" => {
                self.unchanged()?;
                let checked = self.version.as_ref().context("Review a version first.")?;
                ensure!(
                    self.runner.status().timers.is_empty()
                        && r["confirmed"] == true
                        && r["approval"] == checked.approval,
                    "Review and confirm this exact version and new destination first."
                );
                let version = self.version.take().context("Review a version first.")?;
                self.recovery = Some(recovery::CopyTask::start(version)?);
                self.review = None;
                self.revision += 1;
            }
            "save" => {
                let job = Job::deserialize(&r["job"])?;
                self.paused(job.id)?;
                validate_roots(&job)?;
                let id = self.catalog.upsert(&self.dir, job)?;
                self.review = None;
                self.revision += 1;
                return Ok(json!(self.catalog.get(id)));
            }
            "forget" => {
                ensure!(r["confirmed"] == true, "Confirm removal of the saved job.");
                let id = job_id(r)?;
                self.paused(id)?;
                self.catalog.get(id).context("Choose an existing job.")?;
                self.catalog.forget(&self.dir, id)?;
                if self.review.as_ref().is_some_and(|v| v.plan.job.id == id) {
                    self.review = None;
                    self.revision += 1;
                }
            }
            "review" => {
                let id = job_id(r)?;
                if r["pause"] != true {
                    self.paused(id)?;
                }
                self.submit_review(id)?;
            }
            "view" => return view(self.current(r)?, self.revision, Filter::deserialize(r)?),
            "choose" => {
                self.current(r)?;
                let filter = Filter::deserialize(r)?;
                let review = self.review.as_deref_mut().context("No active review.")?;
                choose(review, r)?;
                self.revision += 1;
                return view(review, self.revision, filter);
            }
            "apply" => self.apply(r)?,
            _ => bail!("Unknown sync action."),
        }
        Ok(Value::Null)
    }
}

impl Engine {
    pub fn handle(&mut self, r: &Value) -> Result<Value> {
        let op = r["op"].as_str().context("Choose a sync action.")?;
        if op == "defaults" {
            return Ok(json!({"job":Job::default(),"versions":guard::VERSIONS}));
        }
        if op == "draft" {
            return Ok(json!(draft(r)?));
        }
        if op == "folder" {
            let path = Path::new(r["path"].as_str().context("Choose a folder.")?);
            folder(path)?;
            guard::Tree::lock(path)?;
            return Ok(json!(path));
        }
        if self.workspace.is_none() {
            self.workspace = Some(Workspace::open(crate::data_dir()?)?);
        }
        self.workspace
            .as_mut()
            .context("No active workspace.")?
            .handle(r, op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_sync_engine::{
        engine::{self, Monitor},
        jobs::Mode,
    };
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    struct Fixture {
        workspace: Workspace,
        job: Job,
        _folder: tempfile::TempDir,
    }
    impl Fixture {
        fn new(mode: Mode) -> Result<Self> {
            let folder = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
            let roots = ["a", "b", "profile"].map(|name| folder.path().join(name));
            for dir in &roots {
                fs::create_dir(dir)?;
            }
            let mut workspace = Workspace::open(roots[2].clone())?;
            let mut job = Job {
                name: "Synthetic".into(),
                folders: [
                    roots[0].display().to_string(),
                    roots[1].display().to_string(),
                ],
                mode,
                ..Job::default()
            };
            job.id = workspace.catalog.upsert(&workspace.dir, job.clone())?;
            Ok(Self {
                workspace,
                job,
                _folder: folder,
            })
        }
        fn wait(&mut self) -> Result<Value> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let value = self.workspace.poll()?;
                if !matches!(value["stage"].as_str(), Some("running" | "queued")) {
                    return Ok(value);
                }
                ensure!(Instant::now() < deadline, "Synthetic worker timeout");
                thread::sleep(Duration::from_millis(5));
            }
        }
        fn watched_request(&mut self) -> Result<Value> {
            self.workspace.submit_review(self.job.id)?;
            let ready = self.wait()?;
            let view = &ready["view"];
            Ok(
                json!({"id":self.job.id, "revision":view["revision"], "changes":view["changes"],
                "watch":true, "confirmed":true, "approvedInterval":self.job.interval}),
            )
        }
        fn wait_paused(&self, timeout: Duration) -> Result<()> {
            let deadline = Instant::now() + timeout;
            while self.workspace.paused(self.job.id).is_err() {
                ensure!(Instant::now() < deadline, "Expected schedule to stop");
                thread::sleep(Duration::from_millis(30));
            }
            Ok(())
        }
    }

    #[test]
    fn folder_handoff_is_draft_only_and_rejects_whole_invalid_batches() -> Result<()> {
        let f = Fixture::new(Mode::Forward)?;
        let mut engine = Engine::default();
        let [a, b] = &f.job.folders;
        let invalid_file = f.job.root(0).join("not-a-folder");
        fs::write(&invalid_file, b"synthetic")?;
        let left = engine.handle(&json!({"op":"draft", "paths":[a]}))?;
        assert_eq!(left["folders"], json!([a, ""]));
        let pair = engine.handle(&json!({"op":"draft", "paths":[b,a]}))?;
        assert_eq!(pair["id"], 0);
        assert_eq!(pair["folders"], json!([b, a]));
        for paths in [
            json!([]),
            json!([a, a]),
            json!([a, b, b]),
            json!([a, "relative"]),
            json!([a, invalid_file]),
            json!([r"\\server\share\folder"]),
        ] {
            assert!(engine.handle(&json!({"op":"draft","paths":paths})).is_err());
        }
        assert!(engine.workspace.is_none());
        assert!(fs::read_dir(f.job.root(1))?.next().is_none());
        Ok(())
    }

    #[test]
    fn scheduling_needs_separate_consent_and_pausing_keeps_the_saved_job() -> Result<()> {
        let mut f = Fixture::new(Mode::Forward)?;
        fs::write(f.job.root(0).join("planned"), b"synthetic")?;
        let mut request = f.watched_request()?;
        request["approvedInterval"] = json!(0);
        assert!(f.workspace.apply(&request).is_err());
        assert!(!f.job.root(1).join("planned").exists());
        request["approvedInterval"] = json!(f.job.interval);
        f.workspace.apply(&request)?;
        assert_eq!(f.wait()?["watching"], true);
        assert!(f.workspace.paused(f.job.id).is_err());
        assert!(f.workspace.handle(&json!({"job":f.job}), "save").is_err());
        assert!(f.workspace.handle(&request, "forget").is_err());
        assert!(f.workspace.handle(&request, "review").is_err());
        f.workspace.handle(&json!({"all":true}), "pause")?;
        f.wait_paused(Duration::from_secs(5))?;
        assert_eq!(Catalog::load(&f.workspace.dir)?.get(f.job.id), Some(&f.job));
        Ok(())
    }

    #[test]
    fn watched_conflict_stops_before_copying_other_new_files() -> Result<()> {
        let mut f = Fixture::new(Mode::Forward)?;
        f.job.interval = 10;
        f.workspace
            .catalog
            .upsert(&f.workspace.dir, f.job.clone())?;
        for side in 0..2 {
            fs::write(f.job.root(side).join("item"), b"common")?;
        }
        let request = f.watched_request()?;
        f.workspace.apply(&request)?;
        assert_eq!(f.wait()?["watching"], true);
        fs::write(f.job.root(1).join("item"), b"changed on right")?;
        fs::write(f.job.root(0).join("another"), b"new")?;
        f.wait_paused(Duration::from_secs(20))?;
        assert!(!f.job.root(1).join("another").exists());
        assert_eq!(f.workspace.schedules()["latest"]["failed"], true);
        let conflict = f.watched_request()?;
        assert!(f.workspace.apply(&conflict).is_err());
        Ok(())
    }

    #[test]
    fn reviewed_copy_requires_fresh_confirmation_and_keeps_omitted_files_out() -> Result<()> {
        let mut f = Fixture::new(Mode::Forward)?;
        let id = f.job.id;
        fs::write(f.job.root(0).join("one.txt"), b"one")?;
        fs::write(f.job.root(0).join("two.txt"), b"two")?;
        f.workspace.submit_review(id)?;
        let plan = f.wait()?;
        assert_eq!(plan["view"]["changes"], 2);
        assert!(!f.job.root(1).join("one.txt").exists());
        let revision = plan["view"]["revision"].as_u64().unwrap();
        let updated = f.workspace.handle(
            &json!({"id":id,"revision":revision,"index":1,"choice":"omit"}),
            "choose",
        )?;
        assert_eq!(updated["changes"], 1);
        assert!(
            f.workspace
                .apply(&json!({"id":id,"revision":revision,"changes":1,"confirmed":true}))
                .is_err()
        );
        let mut request = json!({"id":id,"revision":updated["revision"],"changes":1});
        assert!(f.workspace.apply(&request).is_err());
        request["confirmed"] = json!(true);
        request["watch"] = json!(true);
        request["approvedInterval"] = json!(f.job.interval);
        assert!(f.workspace.apply(&request).is_err());
        request["watch"] = json!(false);
        f.workspace.apply(&request)?;
        assert_eq!(f.wait()?["stage"], "applied");
        assert_eq!(fs::read(f.job.root(1).join("one.txt"))?, b"one");
        assert!(!f.job.root(1).join("two.txt").exists());
        assert!(f.workspace.apply(&request).is_err());
        Ok(())
    }

    #[test]
    fn one_way_conflict_forbids_right_and_rescan_refuses_late_changes() -> Result<()> {
        let f = Fixture::new(Mode::Forward)?;
        let left = f.job.root(0).join("document");
        let right = f.job.root(1).join("document");
        fs::write(&left, b"left")?;
        fs::write(&right, b"right")?;
        let mut plan = engine::review(&f.workspace.dir, &f.job, &Monitor::default())?;
        assert!(choose(&mut plan, &json!({"index":0,"choice":"right"})).is_err());
        choose(&mut plan, &json!({"index":0,"choice":"left"}))?;
        fs::write(&right, b"changed")?;
        assert!(engine::apply_review(&f.workspace.dir, plan, &Monitor::default()).is_err());
        assert_eq!(fs::read(right)?, b"changed");
        Ok(())
    }

    #[test]
    fn two_way_resolution_preserves_previous_version() -> Result<()> {
        let f = Fixture::new(Mode::Both)?;
        fs::write(f.job.root(0).join("item"), b"original")?;
        fs::write(f.job.root(1).join("item"), b"incoming")?;
        let mut plan = engine::review(&f.workspace.dir, &f.job, &Monitor::default())?;
        choose(&mut plan, &json!({"index":0,"choice":"right"}))?;
        let summary = engine::apply_review(&f.workspace.dir, plan, &Monitor::default())?;
        assert_eq!(summary.versions, 1);
        assert_eq!(fs::read(f.job.root(0).join("item"))?, b"incoming");
        let mut previous = fs::read_dir(f.job.root(0).join(guard::VERSIONS))?;
        assert_eq!(
            fs::read(previous.next().unwrap()?.path().join("item"))?,
            b"original"
        );
        Ok(())
    }

    #[test]
    fn recovery_exports_only_a_confirmed_version_to_a_new_file_outside_the_pair() -> Result<()> {
        let mut f = Fixture::new(Mode::Forward)?;
        let versions = f
            .job
            .root(1)
            .join(guard::VERSIONS)
            .join(format!("20251201-120000-000000001Z-job-{}", f.job.id));
        fs::create_dir_all(&versions)?;
        let source = versions.join("item");
        fs::write(&source, b"previous")?;
        let separate = f._folder.path().join("recovered");
        fs::create_dir(&separate)?;
        let mut request = json!({"id":f.job.id,"file":source,"folder":f.job.root(1)});
        assert!(f.workspace.handle(&request, "version").is_err());
        request["folder"] = json!(separate);
        request["file"] = json!(f.job.root(0).join("item"));
        assert!(f.workspace.handle(&request, "version").is_err());
        request["file"] = json!(source);
        let approval = f.workspace.handle(&request, "version")?;
        let target = separate.join("item.recovered");
        assert!(!target.exists());
        assert!(
            f.workspace
                .handle(&json!({"approval":approval}), "recover")
                .is_err()
        );
        let mut confirm = json!({"approval":approval,"confirmed":true});
        confirm["approval"]["token"] = json!(0);
        assert!(f.workspace.handle(&confirm, "recover").is_err());
        confirm["approval"] = approval;
        fs::write(&target, b"late arrival")?;
        f.workspace.handle(&confirm, "recover")?;
        assert!(f.wait().is_err());
        assert_eq!(fs::read(&target)?, b"late arrival");
        fs::remove_file(&target)?;
        confirm["approval"] = f.workspace.handle(&request, "version")?;
        f.workspace.handle(&confirm, "recover")?;
        let copied = f.wait()?;
        assert_eq!(copied["stage"], "recovered");
        assert_eq!(fs::read(target)?, b"previous");
        assert_eq!(fs::read(source)?, b"previous");
        assert!(f.workspace.handle(&confirm, "recover").is_err());
        Ok(())
    }
}
