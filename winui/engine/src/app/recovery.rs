use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local, NaiveDateTime};
use rusty_sync_engine::{bytes, engine::Monitor, guard, jobs::Job, schedule};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    thread::{self, JoinHandle},
    time::SystemTime,
};

pub(super) struct Version {
    pub(super) approval: Value,
    source: File,
    target: PathBuf,
    size: u64,
    modified: SystemTime,
    _pins: Vec<File>,
    _roots: [guard::Tree; 2],
    destination: guard::Tree,
}

fn version_path(job: &Job, file: &Path) -> Result<(PathBuf, String)> {
    ensure!(crate::store::local(file), "Choose a local archived file.");
    let text = file.to_str().context("Choose a Unicode file name.")?;
    ensure!(
        !text.contains('/') && !text.split('\\').any(|s| matches!(s, "." | "..")),
        "Choose an ordinary version path."
    );
    for side in 0..2 {
        let archive = job.root(side).join(guard::VERSIONS);
        let Ok(relative) = file.strip_prefix(&archive) else {
            continue;
        };
        let mut components = relative.iter();
        let version = components
            .next()
            .and_then(|v| v.to_str())
            .context("Choose a version file.")?;
        let stamp = version
            .strip_suffix(&format!("-job-{}", job.id))
            .context("Choose a version saved by the selected job.")?;
        NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S-%fZ")
            .context("Unrecognized Sync version folder.")?;
        let mut name = None;
        for (index, part) in components.enumerate() {
            let part = part.to_str().context("Choose a Unicode file name.")?;
            guard::component(part)?;
            ensure!(
                index < 96 && !guard::internal(part),
                "Choose a regular archived file."
            );
            name = Some(part);
        }
        return Ok((
            archive,
            format!(
                "{}.recovered",
                name.context("Choose an archived file, not its folder.")?
            ),
        ));
    }
    anyhow::bail!("Choose a file from this job’s .rusty-sync-versions folder.")
}

impl Version {
    pub(super) fn review(dir: &Path, job: &Job, r: &Value, token: u64) -> Result<Self> {
        super::validate_roots(job)?;
        schedule::eligible(job)?;
        let file = Path::new(r["file"].as_str().context("Choose a saved version.")?);
        let folder = Path::new(r["folder"].as_str().context("Choose a recovery folder.")?);
        let (archive, name) = version_path(job, file)?;
        guard::component(&name)?;
        super::folder(folder)?;
        schedule::local(folder)?;
        let roots = guard::check_pair(job.root(0), job.root(1))?;
        let destination = guard::Tree::lock(folder)?;
        let profile = guard::Tree::lock(dir)?;
        ensure!(
            !roots
                .iter()
                .any(|root| root.overlaps(&destination) || root.overlaps(&profile))
                && !destination.overlaps(&profile),
            "Choose a separate recovery folder outside both job folders and Sync’s profile."
        );
        let target = folder.join(name);
        guard::validate(&target)?;
        ensure!(
            guard::info(&target)?.is_none(),
            "A recovery copy already exists there. Choose another folder."
        );
        // Sync roots deliberately exclude version folders. Pin each ordinary
        // archive ancestor separately, then keep this exact file locked through review.
        let mut parent = archive;
        let mut pins = vec![guard::pin(&parent)?];
        let rest = file
            .parent()
            .context("No archive folder.")?
            .strip_prefix(&parent)?;
        for part in rest {
            parent.push(part);
            pins.push(guard::pin(&parent)?);
        }
        let source = guard::open(file, false)?;
        let meta = source.metadata()?;
        let size = meta.len();
        let modified = meta.modified()?;
        let approval = json!({"id":job.id,"token":token,"file":file,"target":target,"bytes":size,
            "size":bytes(size),"modified":DateTime::<Local>::from(modified).format("%Y-%m-%d %H:%M:%S").to_string()});
        Ok(Self {
            approval,
            source,
            target,
            size,
            modified,
            _pins: pins,
            _roots: roots,
            destination,
        })
    }

    fn copy(mut self, monitor: &Monitor) -> Result<Value> {
        let parent = self.target.parent().context("Choose a recovery folder.")?;
        schedule::local(parent)?;
        ensure!(
            guard::identity(&guard::pin(parent)?)? == self.destination.id(),
            "Recovery folder changed. Select it again."
        );
        let mut stage = guard::Stage::new(parent)?;
        let hash = digest(&mut self.source, &mut stage.file, self.size, monitor)?;
        stage.file.set_modified(self.modified)?;
        stage.file.sync_all()?;
        stage.file.rewind()?;
        monitor.progress.lock().unwrap().action = "Verifying the recovery copy".into();
        let verified = digest(&mut stage.file, &mut std::io::sink(), self.size, monitor)?;
        ensure!(
            hash == verified,
            "The staged recovery copy did not match its source."
        );
        monitor.check()?;
        stage
            .publish(&self.target)
            .context("Could not publish a new copy. Existing files were not replaced.")?;
        Ok(json!({"stage":"recovered","path":self.target,"hash":hash}))
    }
}

fn digest(
    input: &mut File,
    out: &mut impl Write,
    expected: u64,
    monitor: &Monitor,
) -> Result<String> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut hash = Sha256::new();
    let mut total = 0;
    loop {
        monitor.check()?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= expected, "File changed while recovering.");
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        let mut progress = monitor.progress.lock().unwrap();
        progress.bytes += n as u64;
        progress.done += n;
    }
    ensure!(total == expected, "Incomplete file. No copy published.");
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) struct CopyTask {
    monitor: Monitor,
    worker: Option<JoinHandle<Result<Value>>>,
}

impl CopyTask {
    pub(super) fn start(version: Version) -> Result<Self> {
        let monitor = Monitor::default();
        {
            let mut progress = monitor.progress.lock().unwrap();
            progress.action = "Reading the archived version".into();
            progress.total = (version.size as usize).saturating_mul(2);
        }
        let live = monitor.clone();
        let worker = thread::Builder::new()
            .name("Sync recovery".into())
            .spawn(move || version.copy(&live))?;
        Ok(Self {
            monitor,
            worker: Some(worker),
        })
    }
    pub(super) fn poll(&mut self) -> Option<Result<Value>> {
        if self
            .worker
            .as_ref()
            .is_none_or(|worker| !worker.is_finished())
        {
            return None;
        }
        Some(
            self.worker
                .take()?
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Recovery worker stopped."))),
        )
    }
    pub(super) fn progress(&self) -> Value {
        let p = self.monitor.progress.lock().unwrap();
        json!({"stage":"running","task":"Recovery copy","action":p.action,"bytes":bytes(p.bytes),
            "entries":1,"done":p.done,"total":p.total})
    }
    pub(super) fn cancel(&self) {
        self.monitor.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for CopyTask {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.cancel();
            let _ = worker.join();
        }
    }
}
