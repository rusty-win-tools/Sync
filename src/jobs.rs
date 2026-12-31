use crate::guard;
use anyhow::{Context, Result, ensure};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_JOBS: usize = 64;
const CATALOG_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Mode {
    #[default]
    Forward,
    Both,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Forward => "Left → right",
            Self::Both => "Two-way",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub folders: [String; 2],
    pub mode: Mode,
    pub excludes: String,
    pub interval: u64,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            folders: Default::default(),
            mode: Mode::Forward,
            excludes: "Thumbs.db\ndesktop.ini\n~$*\n*.tmp\n$Recycle.Bin\nSystem Volume Information"
                .into(),
            interval: 60,
        }
    }
}

impl Job {
    pub fn root(&self, side: usize) -> &Path {
        Path::new(&self.folders[side])
    }

    pub fn from_drop(paths: &[PathBuf]) -> Result<Self> {
        ensure!(
            (1..=2).contains(&paths.len()),
            "Drop one or two existing folders, not files"
        );
        if paths.len() == 2 {
            guard::check_pair(&paths[0], &paths[1])?;
        } else {
            guard::Tree::lock(&paths[0])?;
        }
        let mut job = Self::default();
        for (slot, path) in job.folders.iter_mut().zip(paths) {
            *slot = path.display().to_string();
        }
        job.name = paths[0]
            .file_name()
            .unwrap_or(paths[0].as_os_str())
            .to_string_lossy()
            .chars()
            .take(100)
            .collect();
        Ok(job)
    }

    pub fn rules(&self) -> Result<GlobSet> {
        ensure!(self.excludes.len() <= 8192, "Exclusions exceed 8 KiB");
        let mut builder = GlobSetBuilder::new();
        for rule in self
            .excludes
            .lines()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            let pattern = rule.replace('\\', "/");
            builder.add(
                GlobBuilder::new(&pattern)
                    .case_insensitive(true)
                    .literal_separator(true)
                    .backslash_escape(false)
                    .build()
                    .with_context(|| format!("Invalid exclusion: {rule}"))?,
            );
        }
        Ok(builder.build()?)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty()
                && self.name.len() <= 512
                && !self.name.chars().any(char::is_control),
            "Enter a job name (up to 512 bytes)"
        );
        for folder in &self.folders {
            guard::validate(Path::new(folder))?;
        }
        ensure!(
            !guard::overlap(self.root(0), self.root(1)),
            "Choose different, non-nested folders"
        );
        ensure!(
            (10..=86400).contains(&self.interval),
            "Choose a poll interval of 10 to 86,400 seconds"
        );
        self.rules()?;
        Ok(())
    }

    pub fn same_scope(&self, other: &Self) -> bool {
        self.folders == other.folders && self.mode == other.mode && self.excludes == other.excludes
    }
}

pub fn read_json<T: DeserializeOwned>(path: &Path, limit: usize) -> Result<Option<T>> {
    if guard::info(path)?.is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    guard::open(path, false)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "State is too large: {}",
        path.display()
    );
    Ok(Some(serde_json::from_slice(&bytes).with_context(|| {
        format!("Invalid state: {}", path.display())
    })?))
}

pub fn pending_json(
    path: &Path,
    value: &impl Serialize,
    limit: usize,
) -> Result<tempfile::NamedTempFile> {
    let data = serde_json::to_vec(value)?;
    ensure!(
        data.len() <= limit,
        "State is too large: {}",
        path.display()
    );
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("State folder missing")?)?;
    file.write_all(&data)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub fn write_json(path: &Path, value: &impl Serialize, limit: usize) -> Result<()> {
    pending_json(path, value, limit)?.persist(path)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub jobs: Vec<Job>,
}

impl Catalog {
    pub fn load(dir: &Path) -> Result<Self> {
        let data: Self = read_json(&dir.join("jobs.json"), CATALOG_LIMIT)?.unwrap_or_default();
        let mut ids = HashSet::new();
        ensure!(data.jobs.len() <= MAX_JOBS, "Too many stored jobs");
        for job in &data.jobs {
            ensure!(
                job.id != 0 && ids.insert(job.id),
                "Invalid or duplicate job ID"
            );
            job.validate()?;
        }
        Ok(data)
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    fn save_next(&mut self, dir: &Path, next: Self) -> Result<()> {
        ensure!(
            *self == Self::load(dir)?,
            "Jobs changed on disk. Reopen Sync to reload them"
        );
        write_json(&dir.join("jobs.json"), &next, CATALOG_LIMIT)?;
        *self = next;
        Ok(())
    }

    pub fn upsert(&mut self, dir: &Path, mut job: Job) -> Result<u64> {
        job.name = job.name.trim().to_string();
        job.validate()?;
        ensure!(
            !self
                .jobs
                .iter()
                .any(|j| j.id != job.id && j.name.to_lowercase() == job.name.to_lowercase()),
            "Use a unique job name"
        );
        let mut next = self.clone();
        let original = job.id;
        if original == 0 || !job.same_scope(self.get(original).context("Unknown job")?) {
            let clock = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as u64;
            job.id = clock.max(
                self.jobs
                    .iter()
                    .map(|j| j.id)
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .context("Job ID exhausted")?,
            );
        }
        let id = job.id;
        if original == 0 {
            ensure!(
                next.jobs.len() < MAX_JOBS,
                "You can save up to {MAX_JOBS} jobs"
            );
            next.jobs.push(job);
        } else {
            *next
                .jobs
                .iter_mut()
                .find(|j| j.id == original)
                .context("Unknown job")? = job;
        }
        self.save_next(dir, next)?;
        Ok(id)
    }

    pub fn forget(&mut self, dir: &Path, id: u64) -> Result<()> {
        let mut next = self.clone();
        next.jobs.retain(|j| j.id != id);
        self.save_next(dir, next)
    }
}
