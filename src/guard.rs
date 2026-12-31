use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::*;

pub const VERSIONS: &str = ".rusty-sync-versions";
pub const STAGE: &str = ".rusty-sync-stage-";

pub fn internal(name: &str) -> bool {
    name.eq_ignore_ascii_case(VERSIONS) || name.to_ascii_lowercase().starts_with(STAGE)
}

pub fn component(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    let device = ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !name.chars().any(char::is_control)
            && !name.contains([':', '\\', '/', '*', '?', '"', '<', '>', '|'])
            && !matches!(
                stem.as_str(),
                "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
            )
            && !device,
        "Unsupported Windows name: {name:?}"
    );
    Ok(())
}

pub fn validate(path: &Path) -> Result<()> {
    let text = path.to_str().context("Use Unicode folder names")?;
    ensure!(
        path.is_absolute()
            && text.len() <= 4096
            && !text.contains('/')
            && !text.split('\\').any(|s| matches!(s, "." | "..")),
        "Use an absolute drive or UNC path without . or .. components"
    );
    let mut parts = path.components();
    let Some(Component::Prefix(p)) = parts.next() else {
        bail!("Choose an absolute drive or UNC path")
    };
    match p.kind() {
        Prefix::Disk(_) => {}
        Prefix::UNC(server, share) => {
            component(server.to_str().context("Invalid server name")?)?;
            component(share.to_str().context("Invalid share name")?)?;
        }
        _ => bail!("Device and verbatim paths are not supported"),
    }
    for part in parts {
        if let Component::Normal(name) = part {
            let name = name.to_str().context("Use a Unicode path")?;
            component(name)?;
            ensure!(
                !internal(name),
                "Do not sync Sync's own staging or version folders"
            );
        }
    }
    Ok(())
}

pub fn ordinary(meta: &Metadata) -> Result<()> {
    ensure!(
        meta.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_ENCRYPTED
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            == 0,
        "Link, junction, EFS file or offline placeholder. Exclude it or choose a regular folder"
    );
    Ok(())
}

pub fn info(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ordinary(&meta).with_context(|| path.display().to_string())?;
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

pub fn pin(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)
        .with_context(|| format!("Folder unavailable: {}", path.display()))?;
    let meta = file.metadata()?;
    ordinary(&meta).with_context(|| path.display().to_string())?;
    ensure!(meta.is_dir(), "Not a folder: {}", path.display());
    Ok(file)
}

pub fn open(path: &Path, for_version: bool) -> Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | if for_version { DELETE } else { 0 })
        .share_mode(FILE_SHARE_READ)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_SEQUENTIAL_SCAN,
        )
        .open(path)
        .with_context(|| format!("Cannot lock file: {}", path.display()))?;
    let meta = file.metadata()?;
    ordinary(&meta)?;
    ensure!(meta.is_file(), "Not a file: {}", path.display());
    if for_version {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error())
                .context("Cannot check the original's link count");
        }
        ensure!(
            info.nNumberOfLinks <= 1,
            "Cannot keep an independent version of a hard-linked file: {}",
            path.display()
        );
    }
    Ok(file)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Identity {
    volume: u32,
    index: u64,
}

pub fn identity(file: &File) -> Result<Identity> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error()).context("Cannot identify this drive or share");
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    ensure!(index != 0, "The file system must supply stable folder IDs");
    Ok(Identity {
        volume: info.dwVolumeSerialNumber,
        index,
    })
}

pub struct Tree {
    _pins: Vec<File>,
    ids: Vec<Identity>,
}

impl Tree {
    // Deny rename/delete on every ancestor while checking and publishing descendants.
    pub fn lock(path: &Path) -> Result<Self> {
        validate(path)?;
        let mut parents: Vec<_> = path.ancestors().filter(|p| p.is_absolute()).collect();
        parents.reverse();
        let pins: Vec<_> = parents.into_iter().map(pin).collect::<Result<_>>()?;
        let ids = pins.iter().map(identity).collect::<Result<_>>()?;
        Ok(Self { _pins: pins, ids })
    }

    pub fn id(&self) -> Identity {
        *self.ids.last().expect("an absolute path has a root")
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.ids.contains(&other.id()) || other.ids.contains(&self.id())
    }
}

pub fn overlap(a: &Path, b: &Path) -> bool {
    let a = a.as_os_str().to_string_lossy().to_uppercase();
    let b = b.as_os_str().to_string_lossy().to_uppercase();
    Path::new(&a).starts_with(&b) || Path::new(&b).starts_with(&a)
}

pub fn check_pair(a: &Path, b: &Path) -> Result<[Tree; 2]> {
    let pair = [Tree::lock(a)?, Tree::lock(b)?];
    ensure!(
        !pair[0].overlaps(&pair[1]) && !overlap(&fs::canonicalize(a)?, &fs::canonicalize(b)?),
        "Choose different, non-nested folders (including aliases and mapped drives)"
    );
    Ok(pair)
}

pub fn version_dir(path: &Path) -> Result<File> {
    if info(path)?.is_none() {
        fs::create_dir(path)?;
    }
    pin(path)
}

pub struct Stage {
    // Close our exclusive handle before TempPath cleans up an unpublished file.
    pub file: File,
    path: tempfile::TempPath,
}

impl Stage {
    pub fn new(parent: &Path) -> Result<Self> {
        let (file, path) = tempfile::Builder::new()
            .prefix(STAGE)
            .suffix(".part")
            .make_in(parent, |name| {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
                    .share_mode(0)
                    .open(name)
            })?
            .into_parts();
        Ok(Self { file, path })
    }

    pub fn publish(&mut self, destination: &Path) -> io::Result<()> {
        rename_locked(&self.file, destination)?;
        self.path.disable_cleanup(true);
        Ok(())
    }
}

// Move the exact, write-locked file we hashed, never a newer file at the same path.
// FILE_RENAME_INFO ends in a variable-length UTF-16 name. Zero flags forbid replacement.
pub fn rename_locked(file: &File, target: &Path) -> io::Result<()> {
    let name: Vec<u16> = target.as_os_str().encode_wide().collect();
    let bytes = std::mem::size_of_val(name.as_slice());
    let needed = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut buffer = vec![0usize; needed.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).FileNameLength = bytes as u32;
        let dst = buffer
            .as_mut_ptr()
            .byte_add(std::mem::offset_of!(FILE_RENAME_INFO, FileName))
            .cast();
        std::ptr::copy_nonoverlapping(name.as_ptr(), dst, name.len());
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            needed as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
