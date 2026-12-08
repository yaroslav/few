//! Copy-on-write clones of a file: an instant copy sharing the file's blocks
//! until either is written, which no other program can reach. macOS clones on
//! APFS (`fclonefileat`), Linux on filesystems that share extents (btrfs,
//! XFS: `FICLONE`); elsewhere, and where the filesystem can't, there is none.

use std::fs::File;
use std::path::Path;

use crate::held::Snapshots;

/// A clone of `file` (found at `path`) that few alone holds, made in the
/// temporary folder when that is on the file's filesystem, else (or when that
/// fails) beside the file; `None` where none can be made.
pub(crate) fn clone(
    path: &Path,
    file: &File,
    snapshots: &Snapshots,
) -> Option<File> {
    if !snapshots.clone {
        return None;
    }
    folders(path, file, snapshots)
        .into_iter()
        .find_map(|folder| clone_into(file, &folder).ok())
}

/// Where a clone of `file` may go, the first tried first: a clone must be on
/// the file's own filesystem.
#[cfg(unix)]
fn folders(
    path: &Path,
    file: &File,
    snapshots: &Snapshots,
) -> Vec<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let Ok(device) = file.metadata().map(|meta| meta.dev()) else {
        return Vec::new();
    };
    let temp_device = snapshots.temp_device.or_else(|| {
        std::fs::metadata(&snapshots.temp_dir)
            .ok()
            .map(|meta| meta.dev())
    });
    let mut folders = Vec::new();
    if temp_device == Some(device) {
        folders.push(snapshots.temp_dir.clone());
    }
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => {
            folders.push(".".into())
        }
        Some(parent) => folders.push(parent.to_path_buf()),
        None => {}
    }
    folders
}

#[cfg(not(unix))]
fn folders(_: &Path, _: &File, _: &Snapshots) -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// Clones `file` into `folder` (macOS): made under a name no other file has,
/// opened, and the name removed at once.
#[cfg(target_os = "macos")]
fn clone_into(file: &File, folder: &Path) -> std::io::Result<File> {
    use std::sync::atomic::{AtomicU64, Ordering};

    use rustix::fs::{AtFlags, CloneFlags, Mode, OFlags};

    static MADE: AtomicU64 = AtomicU64::new(0);
    let dir = rustix::fs::open(
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut tries = 0;
    let name = loop {
        let name = format!(
            ".few-snapshot-{}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        );
        // Owned by few, whoever owns the file.
        match rustix::fs::fclonefileat(
            file,
            &dir,
            &name,
            CloneFlags::NOOWNERCOPY,
        ) {
            Ok(()) => break name,
            Err(rustix::io::Errno::EXIST) if tries < 8 => tries += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let opened = rustix::fs::openat(
        &dir,
        &name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    );
    let unnamed = rustix::fs::unlinkat(&dir, &name, AtFlags::empty());
    let clone = opened?;
    unnamed?;
    Ok(File::from(clone))
}

/// Clones `file` into a file in `folder` that never has a name (Linux).
#[cfg(target_os = "linux")]
fn clone_into(file: &File, folder: &Path) -> std::io::Result<File> {
    let clone = tempfile::tempfile_in(folder)?;
    rustix::fs::ioctl_ficlone(&clone, file)?;
    Ok(clone)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn clone_into(_: &File, _: &Path) -> std::io::Result<File> {
    Err(std::io::ErrorKind::Unsupported.into())
}
