use crate::{
    guard::{self, Identity, Tree},
    jobs::{self, Job, Mode},
};
use anyhow::{Context, Result, bail, ensure};
use globset::GlobSet;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

const ENTRY_LIMIT: usize = 100_000;
const STATE_LIMIT: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 96;

#[derive(Default, Clone)]
pub struct Progress {
    pub action: String,
    pub entries: usize,
    pub bytes: u64,
    pub done: usize,
    pub total: usize,
}

#[derive(Default, Clone)]
pub struct Monitor {
    pub stop: Arc<AtomicBool>,
    pub progress: Arc<Mutex<Progress>>,
}

impl Monitor {
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.stop.load(Ordering::Relaxed),
            "Cancelled. Completed copies are kept"
        );
        Ok(())
    }

    fn at(&self, action: &str, path: &Path) -> Result<()> {
        self.check()?;
        self.progress.lock().unwrap().action = format!("{action}  ·  {}", path.display());
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub modified: SystemTime,
    pub size: u64,
    pub hash: Option<String>,
}

impl Entry {
    pub fn dir(&self) -> bool {
        self.hash.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Add(usize),
    Update(usize),
    Conflict(&'static str),
    Keep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub sides: [Option<Entry>; 2],
    pub action: Action,
}

impl Change {
    pub fn optional(&self) -> bool {
        matches!(self.action, Action::Add(_) | Action::Update(_))
            && self.sides.iter().flatten().all(|item| !item.dir())
    }

    pub fn can_use(&self, side: usize, mode: Mode) -> bool {
        side < 2
            && (side == 0 || mode == Mode::Both)
            && matches!(self.action, Action::Conflict(_))
            && self.sides[side].as_ref().is_some_and(|s| !s.dir())
            && self.sides[1 - side].as_ref().is_none_or(|s| !s.dir())
    }

    pub fn from(&self, choice: Option<usize>) -> Option<usize> {
        match self.action {
            Action::Add(side) | Action::Update(side) => Some(side),
            Action::Conflict(_) => choice,
            Action::Keep => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub job: Job,
    pub rows: Vec<Change>,
    pub equal: usize,
    pub skipped: usize,
    pub first: bool,
    state_changed: bool,
    roots: [Identity; 2],
    common: BTreeMap<String, String>,
}

#[derive(Debug)]
pub struct Review {
    pub plan: Plan,
    pub choices: BTreeMap<usize, usize>,
    pub omitted: BTreeSet<usize>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Summary {
    pub folders: usize,
    pub added: usize,
    pub versions: usize,
    pub conflicts: usize,
    pub kept: usize,
    pub bytes: u64,
}

impl Summary {
    pub fn count(&self) -> usize {
        self.folders + self.added + self.versions
    }

    pub fn describe(&self) -> String {
        format!(
            "{} new files · {} folders · {} replacements · {} · {} unresolved · {} kept",
            self.added,
            self.folders,
            self.versions,
            pulse_ui::bytes(self.bytes),
            self.conflicts,
            self.kept
        )
    }
}

impl Review {
    pub fn source(&self, index: usize) -> Option<usize> {
        if self.omitted.contains(&index) {
            return None;
        }
        self.plan.rows[index].from(self.choices.get(&index).copied())
    }

    pub fn summary(&self) -> Summary {
        let mut counts = Summary::default();
        for (index, row) in self.plan.rows.iter().enumerate() {
            if let Some(side) = self.source(index) {
                if let Some(item) = &row.sides[side] {
                    if item.dir() {
                        counts.folders += 1;
                    } else if row.sides[1 - side].is_some() {
                        counts.versions += 1;
                    } else {
                        counts.added += 1;
                    }
                    counts.bytes = counts.bytes.saturating_add(item.size);
                }
            } else if matches!(row.action, Action::Conflict(_)) {
                counts.conflicts += 1;
            } else {
                counts.kept += 1;
            }
        }
        counts
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    job: Job,
    roots: [Identity; 2],
    common: BTreeMap<String, String>,
}

fn state_file(dir: &Path, job: &Job) -> PathBuf {
    dir.join(format!("baseline-{}.json", job.id))
}

struct Session {
    _data: Tree,
    roots: [Tree; 2],
}

impl Session {
    fn open(dir: &Path, job: &Job) -> Result<Self> {
        job.validate()?;
        ensure!(job.id > 0, "Save the job before scanning");
        let roots = guard::check_pair(job.root(0), job.root(1))?;
        let data = Tree::lock(dir)?;
        for root in &roots {
            ensure!(
                !data.overlaps(root),
                "Choose folders outside Sync's own data and its ancestors"
            );
        }
        Ok(Self { _data: data, roots })
    }

    fn ids(&self) -> [Identity; 2] {
        [self.roots[0].id(), self.roots[1].id()]
    }

    fn confirm(&self, job: &Job) -> Result<()> {
        for (side, root) in self.roots.iter().enumerate() {
            ensure!(
                guard::identity(&guard::pin(job.root(side))?)? == root.id(),
                "Root changed or disconnected: {}",
                job.root(side).display()
            );
        }
        Ok(())
    }
}

fn stream(
    input: &mut File,
    mut output: impl Write,
    expected: u64,
    monitor: &Monitor,
) -> Result<String> {
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        monitor.check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= expected, "File grew while reading");
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        monitor.progress.lock().unwrap().bytes += n as u64;
    }
    ensure!(total == expected, "File ended early");
    Ok(format!("{:x}", hash.finalize()))
}

type Inventory = BTreeMap<String, (String, Entry)>;

fn scan(root: &Path, rules: &GlobSet, skipped: &mut usize, monitor: &Monitor) -> Result<Inventory> {
    let mut entries = Inventory::new();
    let mut seen = HashSet::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        monitor.at("Scanning", &dir)?;
        let _guard = Tree::lock(&dir)?;
        ensure!(
            seen.insert(_guard.id()),
            "Repeated directory at {}",
            dir.display()
        );
        for found in fs::read_dir(&dir).with_context(|| format!("Cannot list {}", dir.display()))? {
            monitor.check()?;
            let found = found?;
            let leaf = found.file_name();
            let name = leaf
                .to_str()
                .context("Non-Unicode item. Rename or move it before syncing")?;
            let relative = rel.join(name);
            if guard::internal(name) || rules.is_match(&relative) || rules.is_match(name) {
                *skipped += 1;
                continue;
            }
            guard::component(name)?;
            ensure!(
                entries.len() < ENTRY_LIMIT && relative.components().count() <= MAX_DEPTH,
                "Limit reached: {ENTRY_LIMIT} items per folder tree, {MAX_DEPTH} levels"
            );
            let path = found.path();
            let meta = guard::info(&path)?
                .with_context(|| format!("Item vanished: {}", path.display()))?;
            let item = if meta.is_dir() {
                stack.push(relative.clone());
                Entry {
                    size: 0,
                    modified: meta.modified()?,
                    hash: None,
                }
            } else {
                monitor.at("Hashing", &path)?;
                let mut file = guard::open(&path, false)?;
                let meta = file.metadata()?;
                let hash = stream(&mut file, io::sink(), meta.len(), monitor)
                    .with_context(|| path.display().to_string())?;
                Entry {
                    size: meta.len(),
                    modified: meta.modified()?,
                    hash: Some(hash),
                }
            };
            let text = relative.to_str().context("Non-Unicode name")?;
            ensure!(
                entries
                    .insert(text.to_uppercase(), (text.into(), item))
                    .is_none(),
                "Names differ only by case under {}",
                root.display()
            );
            monitor.progress.lock().unwrap().entries += 1;
        }
    }
    Ok(entries)
}

fn decide(sides: &[Option<Entry>; 2], previous: Option<&String>, mode: Mode) -> Option<Action> {
    match (&sides[0], &sides[1]) {
        (Some(left), Some(right)) if left.dir() != right.dir() => {
            Some(Action::Conflict("File versus folder · rename one manually"))
        }
        (Some(left), Some(right)) if left.hash == right.hash => None,
        (Some(left), Some(right)) => Some(if previous.is_none() {
            Action::Conflict("Different on first comparison")
        } else if right.hash.as_ref() == previous {
            Action::Update(0)
        } else if left.hash.as_ref() == previous && mode == Mode::Both {
            Action::Update(1)
        } else if left.hash.as_ref() == previous {
            Action::Conflict("Destination was edited")
        } else {
            Action::Conflict("Both copies were edited")
        }),
        (None, Some(_)) if mode == Mode::Forward => Some(Action::Keep),
        (Some(item), None) | (None, Some(item)) if previous.is_some() && !item.dir() => {
            Some(Action::Conflict("Previously synced file is missing"))
        }
        (Some(_), None) => Some(Action::Add(0)),
        (None, Some(_)) => Some(Action::Add(1)),
        (None, None) => None,
    }
}

pub fn review(dir: &Path, job: &Job, monitor: &Monitor) -> Result<Review> {
    monitor.check()?;
    let session = Session::open(dir, job)?;
    let roots = session.ids();
    let saved: Option<Checkpoint> = jobs::read_json(&state_file(dir, job), STATE_LIMIT)?;
    let first = saved.is_none();
    let mut state_changed = first;
    let mut common = BTreeMap::new();
    if let Some(saved) = saved {
        ensure!(
            saved.job.id == job.id && job.same_scope(&saved.job) && saved.roots == roots,
            "Folder identity changed. Reconnect the original drive or create and review a new job"
        );
        state_changed = saved.job != *job;
        common = saved.common;
    }
    let mut skipped = 0;
    let rules = job.rules()?;
    let mut left = scan(job.root(0), &rules, &mut skipped, monitor).context("Left scan stopped")?;
    let mut right =
        scan(job.root(1), &rules, &mut skipped, monitor).context("Right scan stopped")?;
    session.confirm(job)?;
    let keys: BTreeSet<_> = left.keys().chain(right.keys()).cloned().collect();
    let previous_count = common.len();
    common.retain(|key, _| keys.contains(key));
    state_changed |= previous_count != common.len();
    let mut blocked = HashSet::new();
    let mut rows = Vec::new();
    let mut equal = 0;
    for key in keys {
        monitor.check()?;
        if Path::new(&key)
            .ancestors()
            .skip(1)
            .any(|p| blocked.contains(p))
        {
            skipped += 1;
            continue;
        }
        let pair = [left.remove(&key), right.remove(&key)];
        let path = pair.iter().flatten().next().unwrap().0.clone();
        ensure!(
            pair.iter().flatten().all(|(p, _)| *p == path),
            "Case mismatch at {path}. Align the spelling before syncing"
        );
        let sides = pair.map(|v| v.map(|(_, item)| item));
        match decide(&sides, common.get(&key), job.mode) {
            Some(action) => {
                if matches!(action, Action::Conflict(_)) && sides.iter().flatten().any(Entry::dir) {
                    blocked.insert(PathBuf::from(&key));
                }
                rows.push(Change {
                    path,
                    sides,
                    action,
                });
            }
            None => {
                if let Some(hash) = sides[0].as_ref().and_then(|item| item.hash.as_ref()) {
                    if common.get(&key) != Some(hash) {
                        common.insert(key, hash.clone());
                        state_changed = true;
                    }
                } else {
                    state_changed |= common.remove(&key).is_some();
                }
                equal += 1;
            }
        }
    }
    Ok(Review {
        plan: Plan {
            job: job.clone(),
            rows,
            equal,
            skipped,
            first,
            state_changed,
            roots,
            common,
        },
        choices: BTreeMap::new(),
        omitted: BTreeSet::new(),
    })
}

fn archive(file: &File, root: &Path, version: &str, relative: &Path) -> Result<PathBuf> {
    let mut dir = root.join(guard::VERSIONS);
    let mut pins = vec![guard::version_dir(&dir)?];
    dir.push(version);
    pins.push(guard::version_dir(&dir)?);
    for part in relative.parent().context("Missing version path")? {
        dir.push(part);
        pins.push(guard::version_dir(&dir)?);
    }
    let backup = dir.join(relative.file_name().context("Missing version name")?);
    guard::rename_locked(file, &backup)
        .with_context(|| format!("Cannot version the original at {}", backup.display()))?;
    Ok(backup)
}

struct Batch<'a> {
    job: &'a Job,
    session: Session,
    version: String,
    monitor: &'a Monitor,
}

impl Batch<'_> {
    fn publish(&self, row: &Change, side: usize) -> Result<()> {
        let src = self.job.root(side).join(&row.path);
        let dst = self.job.root(1 - side).join(&row.path);
        let parent = dst.parent().context("No destination parent")?;
        let _source_path = Tree::lock(src.parent().context("No source parent")?)?;
        let _target_path = Tree::lock(parent)?;
        let expected = row.sides[side].as_ref().context("Missing source")?;
        let current = &row.sides[1 - side];
        self.session.confirm(self.job)?;
        self.monitor.at("Copying", &src)?;
        if expected.dir() {
            let _source = guard::pin(&src)?;
            ensure!(current.is_none(), "Cannot replace a directory");
            fs::create_dir(&dst)?;
            return Ok(());
        }
        let mut source = guard::open(&src, false)?;
        let mut stage = guard::Stage::new(parent)?;
        let digest = stream(&mut source, &mut stage.file, expected.size, self.monitor)?;
        ensure!(
            Some(&digest) == expected.hash.as_ref(),
            "Source changed since review"
        );
        stage.file.set_modified(expected.modified)?;
        stage.file.sync_all()?;
        self.monitor.at("Checking staged copy", &dst)?;
        stage.file.rewind()?;
        ensure!(
            stream(&mut stage.file, io::sink(), expected.size, self.monitor)? == digest,
            "Staged copy failed SHA-256 verification"
        );

        let locked = if let Some(original) = current {
            self.monitor.at("Checking current destination", &dst)?;
            let mut old = guard::open(&dst, true)?;
            let hash = stream(&mut old, io::sink(), original.size, self.monitor)?;
            ensure!(
                Some(&hash) == original.hash.as_ref(),
                "Destination changed since review"
            );
            Some(old)
        } else {
            None
        };
        self.session.confirm(self.job)?;
        self.monitor.at("Publishing", &dst)?;
        // No cancellation between moving the locked original and publishing or rolling back.
        let backup = if let Some(file) = &locked {
            Some(archive(
                file,
                self.job.root(1 - side),
                &self.version,
                Path::new(&row.path),
            )?)
        } else {
            None
        };
        if let Err(error) = stage.publish(&dst) {
            if let (Some(file), Some(path)) = (locked, backup)
                && let Err(restore) = guard::rename_locked(&file, &dst)
            {
                bail!(
                    "Publish failed: {error}. Restore failed: {restore}. Original version: {}",
                    path.display()
                );
            }
            bail!("Could not publish without overwriting: {error}");
        }
        Ok(())
    }
}

fn apply(dir: &Path, review: Review, monitor: &Monitor) -> Result<Summary> {
    ensure!(
        review
            .omitted
            .iter()
            .all(|&i| review.plan.rows.get(i).is_some_and(Change::optional)),
        "Only planned file copies may be omitted"
    );
    for (&index, &side) in &review.choices {
        ensure!(
            review
                .plan
                .rows
                .get(index)
                .is_some_and(|r| r.can_use(side, review.plan.job.mode)),
            "Invalid conflict resolution. Review this job again"
        );
    }
    let summary = review.summary();
    let actions = (0..review.plan.rows.len())
        .filter_map(|i| review.source(i).map(|side| (i, side)))
        .collect::<Vec<_>>();
    let Plan {
        job,
        roots,
        rows,
        mut common,
        state_changed,
        ..
    } = review.plan;
    let session = Session::open(dir, &job)?;
    ensure!(
        session.ids() == roots,
        "Root changed. Review this job again"
    );
    // Preflight the projected baseline before publishing any user files. Idle polls
    // don't need to rewrite a potentially large baseline.
    for &(i, side) in &actions {
        monitor.check()?;
        let row = &rows[i];
        if let Some(hash) = &row.sides[side].as_ref().context("Missing source")?.hash {
            common.insert(row.path.to_uppercase(), hash.clone());
        } else {
            common.remove(&row.path.to_uppercase());
        }
    }
    let path = state_file(dir, &job);
    let pending = if state_changed || summary.count() > 0 {
        Some(jobs::pending_json(
            &path,
            &Checkpoint {
                job: job.clone(),
                roots,
                common,
            },
            STATE_LIMIT,
        )?)
    } else {
        None
    };
    let batch = Batch {
        session,
        job: &job,
        version: format!(
            "{}-job-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S-%fZ"),
            job.id
        ),
        monitor,
    };
    monitor.progress.lock().unwrap().total = summary.count();
    for (i, side) in actions {
        monitor.check()?;
        let row = &rows[i];
        batch
            .publish(row, side)
            .with_context(|| format!("Stopped at {}", row.path))?;
        monitor.progress.lock().unwrap().done += 1;
    }
    batch.session.confirm(&job)?;
    monitor.check()?;
    if let Some(pending) = pending {
        pending
            .persist(path)
            .context("Copies are kept; could not save the new baseline")?;
    }
    Ok(summary)
}

pub fn apply_review(dir: &Path, reviewed: Review, monitor: &Monitor) -> Result<Summary> {
    let fresh = review(dir, &reviewed.plan.job, monitor)?;
    ensure!(
        fresh.plan == reviewed.plan,
        "Changes since review. Nothing applied; scan again"
    );
    apply(dir, reviewed, monitor)
}

pub fn poll(dir: &Path, job: &Job, monitor: &Monitor) -> Result<Summary> {
    let reviewed = review(dir, job, monitor)?;
    ensure!(
        !reviewed.plan.first,
        "Baseline unavailable; review and confirm the job again"
    );
    let conflicts = reviewed.summary().conflicts;
    ensure!(
        conflicts == 0,
        "{conflicts} conflicts need review. No automatic copies made"
    );
    apply(dir, reviewed, monitor)
}
