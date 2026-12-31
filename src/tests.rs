use crate::{
    engine::{self, Action, Monitor, Review},
    guard,
    jobs::{Catalog, Job, Mode},
    runner::{Outcome, Request, Runner},
};
use anyhow::{Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

struct Pair {
    _fixture: tempfile::TempDir,
    left: PathBuf,
    right: PathBuf,
    data: PathBuf,
    job: Job,
}

impl Pair {
    fn new(mode: Mode) -> Result<Self> {
        let fixture = tempfile::Builder::new()
            .prefix(".sync-test-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let left = fixture.path().join("source");
        let right = fixture.path().join("other");
        let data = fixture.path().join("state");
        for dir in [&left, &right, &data] {
            fs::create_dir(dir)?;
        }
        let job = Job {
            id: 1,
            name: "Documents".into(),
            folders: [left.display().to_string(), right.display().to_string()],
            mode,
            interval: 10,
            ..Job::default()
        };
        Ok(Self {
            _fixture: fixture,
            left,
            right,
            data,
            job,
        })
    }

    fn review(&self) -> Result<Review> {
        engine::review(&self.data, &self.job, &Monitor::default())
    }

    fn accept(&self, review: Review) -> Result<()> {
        engine::apply_review(&self.data, review, &Monitor::default())?;
        Ok(())
    }

    fn poll(&self) -> Result<()> {
        engine::poll(&self.data, &self.job, &Monitor::default())?;
        Ok(())
    }
}

fn versions(root: &Path, relative: &str) -> Result<Vec<Vec<u8>>> {
    let mut versions = Vec::new();
    for dir in fs::read_dir(root.join(guard::VERSIONS))? {
        let path = dir?.path().join(relative);
        if path.is_file() {
            versions.push(fs::read(path)?);
        }
    }
    Ok(versions)
}

#[test]
fn forward_dry_run_then_versioned_updates_detect_same_size_and_time() -> Result<()> {
    let mut p = Pair::new(Mode::Forward)?;
    p.job.excludes.push_str("\ncache\nnested\\private\\**");
    let rel = r"nested\Résumé.txt";
    fs::create_dir_all(p.left.join(r"nested\empty"))?;
    fs::create_dir_all(p.left.join(r"nested\private"))?;
    fs::create_dir_all(p.left.join(r"nested\Cache"))?;
    fs::write(p.left.join(r"nested\private\a"), "no")?;
    fs::write(p.left.join(r"nested\Cache\b"), "no")?;
    fs::write(p.left.join(r"nested\Test.TMP"), "no")?;
    fs::write(p.left.join(rel), b"one")?;
    fs::write(p.right.join("extra"), b"keep")?;
    let dry = p.review()?;
    assert_eq!(dry.summary().added, 1);
    assert_eq!(dry.summary().kept, 1);
    assert!(!p.right.join("nested").exists());
    assert_eq!(fs::read_dir(&p.data)?.count(), 0);
    p.accept(dry)?;
    assert!(p.right.join(r"nested\empty").is_dir());
    assert!(!p.right.join(r"nested\private\a").exists());
    assert!(!p.right.join(r"nested\Cache").exists());
    assert!(!p.right.join(r"nested\Test.TMP").exists());
    assert!(!p.left.join("extra").exists());
    assert_eq!(fs::read(p.right.join(rel))?, b"one");
    let time = fs::metadata(p.left.join(rel))?.modified()?;
    fs::write(p.left.join(rel), b"two")?;
    fs::File::options()
        .write(true)
        .open(p.left.join(rel))?
        .set_modified(time)?;
    p.poll()?;
    assert_eq!(fs::read(p.right.join(rel))?, b"two");
    assert_eq!(versions(&p.right, rel)?, [b"one".to_vec()]);
    assert_eq!(p.review()?.summary().count(), 0);
    fs::write(p.right.join(rel), "destination edit")?;
    assert!(p.poll().is_err());
    let mut conflict = p.review()?;
    let idx = conflict
        .plan
        .rows
        .iter()
        .position(|c| c.path == rel)
        .unwrap();
    conflict.choices.insert(idx, 1);
    assert!(p.accept(conflict).is_err());
    assert_eq!(fs::read(p.left.join(rel))?, b"two");
    fs::remove_file(p.left.join(rel))?;
    p.poll()?;
    assert_eq!(fs::read(p.right.join(rel))?, b"destination edit");
    Ok(())
}

#[test]
fn two_way_round_trip_conflicts_and_missing_files_require_a_decision() -> Result<()> {
    let p = Pair::new(Mode::Both)?;
    let left = p.left.join("document");
    let right = p.right.join("document");
    fs::write(&left, b"left")?;
    fs::write(&right, b"right")?;
    fs::write(p.right.join("other"), b"incoming")?;
    let mut plan = p.review()?;
    assert_eq!(plan.summary().conflicts, 1);
    assert_eq!(plan.summary().added, 1);
    plan.choices.insert(0, 0);
    p.accept(plan)?;
    assert_eq!(versions(&p.right, "document")?, [b"right".to_vec()]);
    assert_eq!(fs::read(p.left.join("other"))?, b"incoming");
    fs::write(&right, b"from right")?;
    p.poll()?;
    assert_eq!(fs::read(&left)?, b"from right");
    assert_eq!(versions(&p.left, "document")?, [b"left".to_vec()]);
    fs::write(&left, b"version A")?;
    fs::write(&right, b"version B")?;
    assert!(p.poll().is_err());
    let review = p.review()?;
    assert_eq!(review.summary().conflicts, 1);
    p.accept(review)?;
    assert_eq!(fs::read(&left)?, b"version A");
    assert_eq!(fs::read(&right)?, b"version B");
    let mut resolved = p.review()?;
    resolved.choices.insert(0, 1);
    p.accept(resolved)?;
    assert_eq!(fs::read(&left)?, b"version B");
    fs::remove_file(&right)?;
    assert!(p.poll().is_err());
    assert_eq!(fs::read(&left)?, b"version B");
    assert!(!right.exists());
    let mut restore = p.review()?;
    restore.choices.insert(0, 0);
    p.accept(restore)?;
    assert_eq!(fs::read(right)?, b"version B");
    Ok(())
}

#[test]
fn stale_review_cancel_type_conflict_and_disconnect_never_overwrite() -> Result<()> {
    let p = Pair::new(Mode::Both)?;
    fs::write(p.left.join("A"), "original")?;
    let review = p.review()?;
    fs::write(p.right.join("A"), "other writer")?;
    assert!(p.accept(review).is_err());
    assert_eq!(fs::read(p.right.join("A"))?, b"other writer");
    fs::create_dir(p.left.join("folder"))?;
    fs::write(p.left.join(r"folder\inside"), b"child")?;
    fs::write(p.right.join("folder"), b"collision")?;
    let review = p.review()?;
    assert_eq!(review.plan.rows.len(), 2);
    assert!(
        review
            .plan
            .rows
            .iter()
            .all(|r| matches!(r.action, Action::Conflict(_)))
    );
    assert!(!review.plan.rows[1].can_use(1, Mode::Both));
    let stop = Monitor::default();
    stop.stop.store(true, Ordering::Relaxed);
    assert!(engine::apply_review(&p.data, review, &stop).is_err());
    p.accept(p.review()?)?;
    let offline = p.left.with_file_name("disconnected");
    fs::rename(&p.left, &offline)?;
    assert!(p.poll().is_err());
    assert!(!p.left.exists());
    fs::create_dir(&p.left)?;
    assert!(p.review().is_err());
    assert_eq!(fs::read(p.right.join("folder"))?, b"collision");
    assert_eq!(fs::read(offline.join(r"folder\inside"))?, b"child");
    Ok(())
}

#[test]
fn refuses_overlap_junctions_and_tampered_backup_folders() -> Result<()> {
    let p = Pair::new(Mode::Forward)?;
    let child = p.left.join("child");
    fs::create_dir(&child)?;
    assert!(guard::check_pair(&p.left, &child).is_err());
    assert!(guard::check_pair(&p.left, &p.left).is_err());
    let link = child.join("loop");
    junction::create(&p.left, &link)?;
    assert!(p.review().is_err());
    assert!(guard::check_pair(&link, &p.right).is_err());
    junction::delete(&link)?;
    fs::write(p.left.join("safe"), "original")?;
    p.accept(p.review()?)?;
    fs::write(p.left.join("safe"), "new content")?;
    let trap = p.right.join(guard::VERSIONS);
    junction::create(&p.data, &trap)?;
    assert!(p.poll().is_err());
    junction::delete(&trap)?;
    fs::remove_dir(&trap)?;
    assert_eq!(fs::read(p.right.join("safe"))?, b"original");
    assert!(
        fs::read_dir(&p.right)?
            .all(|e| !guard::internal(&e.unwrap().file_name().to_string_lossy()))
    );
    Ok(())
}

#[test]
fn drop_only_configures_and_jobs_survive_restart() -> Result<()> {
    let p = Pair::new(Mode::Forward)?;
    let mut one = Job::from_drop(std::slice::from_ref(&p.left))?;
    assert!(one.folders[1].is_empty());
    let pair = Job::from_drop(&[p.left.clone(), p.right.clone()])?;
    assert_eq!(pair.folders, p.job.folders);
    assert_eq!(fs::read_dir(&p.data)?.count(), 0);
    fs::write(p.left.join("leaf"), "data")?;
    assert!(Job::from_drop(&[p.left.join("leaf")]).is_err());
    assert!(Job::from_drop(&[p.left.clone(), p.right.clone(), p.data.clone()]).is_err());
    let mut catalog = Catalog::default();
    let id = catalog.upsert(&p.data, pair)?;
    one.name = "Second".into();
    one.folders[1] = r"\\computer\share\folder".into();
    let second = catalog.upsert(&p.data, one)?;
    let mut saved = Catalog::load(&p.data)?;
    assert_eq!(catalog, saved);
    let mut changed = saved.get(id).unwrap().clone();
    changed.interval = 180;
    assert_eq!(saved.upsert(&p.data, changed.clone())?, id);
    changed.mode = Mode::Both;
    assert_ne!(saved.upsert(&p.data, changed)?, id);
    saved.forget(&p.data, second)?;
    assert_eq!(Catalog::load(&p.data)?.jobs.len(), 1);
    assert!(catalog.forget(&p.data, id).is_err());
    assert!(!p.right.join("leaf").exists());
    for path in [
        r"\\?\C:\source",
        r"C:\a\..\b",
        r"C:\data\NUL.txt",
        r"C:\data:file",
        r"relative",
    ] {
        assert!(guard::validate(Path::new(path)).is_err());
    }
    Ok(())
}

#[test]
fn skipping_a_replacement_keeps_the_old_baseline_for_the_next_review() -> Result<()> {
    let pair = Pair::new(Mode::Both)?;
    fs::write(pair.left.join("report"), "one")?;
    pair.accept(pair.review()?)?;
    fs::write(pair.left.join("report"), "two")?;
    fs::write(pair.right.join("notes"), "unrelated")?;
    let mut reviewed = pair.review()?;
    let row = reviewed
        .plan
        .rows
        .iter()
        .position(|c| c.path == "report")
        .unwrap();
    reviewed.omitted.insert(row);
    assert_eq!(reviewed.summary().versions, 0);
    pair.accept(reviewed)?;
    assert_eq!(fs::read(pair.left.join("notes"))?, b"unrelated");
    assert_eq!(fs::read(pair.right.join("report"))?, b"one");
    assert_eq!(pair.review()?.plan.rows[0].action, Action::Update(0));
    fs::write(pair.right.join("report"), "three")?;
    assert_eq!(pair.review()?.summary().conflicts, 1);
    Ok(())
}

#[test]
fn verified_stage_cannot_be_swapped_and_a_late_writer_is_not_clobbered() -> Result<()> {
    let pair = Pair::new(Mode::Forward)?;
    let dest = pair.right.join("late.txt");
    {
        let mut stage = guard::Stage::new(&pair.right)?;
        stage.file.write_all(b"verified")?;
        let staged = fs::read_dir(&pair.right)?.next().unwrap()?.path();
        assert!(fs::write(&staged, "concurrent edit").is_err());
        assert!(fs::rename(staged, pair.right.join("moved")).is_err());
        fs::write(&dest, "arrived after review")?;
        assert!(stage.publish(&dest).is_err());
    }
    assert_eq!(fs::read(&dest)?, b"arrived after review");
    assert_eq!(fs::read_dir(&pair.right)?.count(), 1);
    Ok(())
}

#[test]
fn replacement_requires_a_version_that_cannot_be_changed_by_an_alias() -> Result<()> {
    let pair = Pair::new(Mode::Forward)?;
    fs::write(pair.left.join("file"), "original")?;
    pair.accept(pair.review()?)?;
    fs::hard_link(pair.right.join("file"), pair.data.join("alias"))?;
    fs::write(pair.left.join("file"), "edited")?;
    assert!(pair.poll().is_err());
    assert_eq!(fs::read(pair.right.join("file"))?, b"original");
    assert_eq!(fs::read(pair.data.join("alias"))?, b"original");
    Ok(())
}

#[test]
fn continuous_worker_runs_without_frames_then_pauses_and_logs() -> Result<()> {
    let p = Pair::new(Mode::Both)?;
    let ctx = pulse_ui::egui::Context::default();
    let mut runner = Runner::start(&p.data, &ctx)?;
    runner.submit(Request::Apply(Box::new(p.review()?), true))?;
    let start = Instant::now();
    loop {
        if let Some(result) = runner.take() {
            assert!(matches!(result?, Outcome::Applied(1, _, true)));
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "Worker failed to start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(p.left.join("live"), "change")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.status().logs.len() < 2 {
        ensure!(Instant::now() < deadline, "Schedule did not run");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fs::read(p.right.join("live"))?, b"change");
    runner.pause(None);
    while !runner.status().timers.is_empty() {
        ensure!(Instant::now() < deadline, "Pause did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(runner);
    let restart = Runner::start(&p.data, &ctx)?;
    assert!(restart.status().timers.is_empty());
    assert_eq!(restart.status().logs.len(), 3);
    Ok(())
}
