use crate::jobs::Job;
use anyhow::{Context, Result, ensure};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

fn disk(target: &str) -> bool {
    target
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn local(path: &Path) -> Result<()> {
    let text = path
        .to_str()
        .context("Choose a local drive-letter folder.")?;
    let [letter, b':', b'\\', ..] = text.as_bytes() else {
        anyhow::bail!("Choose a local drive-letter folder.");
    };
    ensure!(letter.is_ascii_alphabetic(), "Choose a local disk folder.");
    let name = [u16::from(letter.to_ascii_uppercase()), u16::from(b':'), 0];
    let mut buffer = [0u16; 2048];
    // Read only the single DOS-device mapping, without opening the drive.
    let count = unsafe { QueryDosDeviceW(name.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    ensure!(count != 0, "Cannot identify the drive. Use manual review.");
    let target = buffer.split(|&unit| unit == 0).next().unwrap_or_default();
    ensure!(
        disk(&String::from_utf16(target)?),
        "Choose a local disk folder. Mapped drives require manual setup and review."
    );
    Ok(())
}

pub fn eligible(job: &Job) -> Result<()> {
    local(job.root(0))?;
    local(job.root(1))
}
