//! A document's bytes held whole for a reader that wants one slice: a
//! copy-on-write snapshot of a file where the filesystem makes one, else the
//! file read into memory, or mapped as it is when it is too large; a stream's
//! bytes in memory or in a file of few's own.

use few_stream::{HeldBytes, MemStore, Snapshots};
use std::fs::{self, File, OpenOptions};
use std::path::Path;

/// `len` bytes that differ from their neighbours, so a slice taken from the
/// wrong place shows.
fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8 ^ seed).collect()
}

fn held(path: &Path, snapshots: &Snapshots) -> HeldBytes {
    HeldBytes::of_file_with(path, File::open(path).unwrap(), snapshots)
        .unwrap()
}

/// The names in `dir`.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            entry.unwrap().file_name().to_string_lossy().into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_snapshot_keeps_the_bytes_when_the_original_is_cut_short_or_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.pdf");
    let first = pattern(1 << 20, 0);
    fs::write(&path, &first).unwrap();

    let bytes =
        HeldBytes::of_file(&path, File::open(&path).unwrap()).unwrap();
    if !matches!(bytes, HeldBytes::Snapshot(_)) {
        // APFS makes clones: on macOS, the temporary folder holds a snapshot.
        if cfg!(target_os = "macos") {
            panic!("no snapshot on macOS: {bytes:?}");
        }
        eprintln!("skipped: this filesystem makes no copy-on-write clones");
        return;
    }
    assert!(bytes.protected());

    // Cut short, then written anew under the same name, as a typesetter
    // rewrites it.
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(4096)
        .unwrap();
    fs::write(&path, pattern(1 << 20, 0x5a)).unwrap();

    assert_eq!(bytes.len(), 1 << 20);
    assert!(
        bytes.as_ref() == first.as_slice(),
        "the rewrite changed the snapshot"
    );
    // Nothing is left beside the file.
    assert_eq!(names(dir.path()), ["book.pdf"]);
}

#[test]
fn where_no_clone_can_be_made_small_files_are_read_into_memory() {
    let dir = tempfile::tempdir().unwrap();
    let no_clones = Snapshots {
        clone: false,
        memory_limit: 64 * 1024,
        ..Snapshots::system()
    };

    let small = dir.path().join("small.pdf");
    let at_the_limit = pattern(64 * 1024, 1);
    fs::write(&small, &at_the_limit).unwrap();
    let bytes = held(&small, &no_clones);
    assert!(matches!(bytes, HeldBytes::Memory(_)), "{bytes:?}");
    assert!(bytes.protected());
    // A copy: what is written to the file later doesn't reach it.
    fs::write(&small, pattern(64 * 1024, 2)).unwrap();
    assert!(bytes.as_ref() == at_the_limit.as_slice());

    let large = dir.path().join("large.pdf");
    let past_it = pattern(64 * 1024 + 1, 3);
    fs::write(&large, &past_it).unwrap();
    let bytes = held(&large, &no_clones);
    assert!(matches!(bytes, HeldBytes::Mapped(_)), "{bytes:?}");
    assert_eq!(bytes.protected(), cfg!(windows));
    assert!(bytes.as_ref() == past_it.as_slice());
}

#[cfg(unix)]
#[test]
fn a_clone_goes_beside_the_file_when_temp_dir_is_elsewhere_never_a_folder() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // A folder is never held, nor a copy of it made.
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("folder");
    fs::create_dir(&inside).unwrap();
    fs::write(inside.join("book.pdf"), pattern(4096, 6)).unwrap();
    // Copies of few's own are made in the temporary folder, under names
    // that start so.
    let ours = format!(".few-snapshot-{}-", std::process::id());
    let left = |dir: &Path| {
        names(dir)
            .into_iter()
            .filter(|n| n.starts_with(&ours))
            .count()
    };
    let temp = std::env::temp_dir();
    let before = left(&temp);

    let folder = HeldBytes::of_file(&inside, File::open(&inside).unwrap());
    let error = folder.expect_err("a folder is held");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(left(&temp), before, "a copy of the folder was left behind");
    assert_eq!(names(dir.path()), ["folder"]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.pdf");
    let written = pattern(256 * 1024, 4);
    fs::write(&path, &written).unwrap();
    let device = fs::metadata(&path).unwrap().dev();
    // The temporary folder told to be on another device than the file.
    let elsewhere = Snapshots {
        temp_device: Some(device.wrapping_add(1)),
        memory_limit: 64 * 1024,
        ..Snapshots::system()
    };

    let bytes = held(&path, &elsewhere);
    if !matches!(bytes, HeldBytes::Snapshot(_)) {
        if cfg!(target_os = "macos") {
            panic!("APFS clones beside the file too: {bytes:?}");
        }
        eprintln!("skipped: this filesystem makes no copy-on-write clones");
        return;
    }
    assert!(bytes.as_ref() == written.as_slice());
    // The clone has no name left.
    assert_eq!(names(dir.path()), ["book.pdf"]);

    // Where the folder can't be written to, no clone is made beside the file:
    // past the memory limit, the file is mapped as it is.
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555))
        .unwrap();
    let bytes = held(&path, &elsewhere);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755))
        .unwrap();
    assert!(matches!(bytes, HeldBytes::Mapped(_)), "{bytes:?}");
    assert!(!bytes.protected());
    assert!(bytes.as_ref() == written.as_slice());
}

#[test]
fn a_complete_stream_is_held_in_memory_or_mapped() {
    let dir = tempfile::tempdir().unwrap();
    for (len, in_memory) in [(0, true), (4096, true), (4097, false)] {
        let written = pattern(len, 5);
        let store = MemStore::new(written.clone());
        let bytes =
            HeldBytes::of_store(&store, 4096, Some(dir.path())).unwrap();
        assert_eq!(matches!(bytes, HeldBytes::Memory(_)), in_memory, "{len}");
        // Past the limit, in a file of few's own that no other program can
        // reach.
        assert_eq!(
            matches!(bytes, HeldBytes::Snapshot(_)),
            !in_memory,
            "{len}"
        );
        assert!(bytes.protected());
        assert!(bytes.as_ref() == written.as_slice(), "{len}");
        assert!(names(dir.path()).is_empty(), "{len}: a file left behind");
    }
}
