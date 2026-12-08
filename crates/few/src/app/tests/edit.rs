//! `e` opens the file shown in the editor, at the line being read, and the
//! file is shown again as the editor left it once few has the terminal
//! back.

use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::origin::FileOrigin;

/// A temporary directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, SeqCst);
        let path = std::env::temp_dir()
            .join(format!("few-edit-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The editor each command asks for: the file and the line.
fn edits(commands: &[Command]) -> Vec<(PathBuf, Option<u64>)> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::Edit { path, line } => Some((path.clone(), *line)),
            _ => None,
        })
        .collect()
}

#[test]
fn e_on_a_file_named_by_a_path_to_standard_input_says_it_cant_be_edited() {
    // `few /dev/stdin < notes.txt`: opened by path, but the editor would
    // open its terminal there.
    let dir = Dir::new();
    // Links to it, the second through the first (a relative one): each step
    // is looked at, as on Linux the end of the chain is whatever standard
    // input is.
    let link = dir.0.join("to-stdin");
    std::os::unix::fs::symlink("/dev/stdin", &link).unwrap();
    let chain = dir.0.join("to-the-link");
    std::os::unix::fs::symlink("to-stdin", &chain).unwrap();
    // (the path, whether `e` refuses it)
    let rows = [
        (PathBuf::from("/dev/stdin"), true),
        (PathBuf::from("/dev//stdin"), true),
        (PathBuf::from("/dev/fd/0"), true),
        (PathBuf::from("/dev/fd/2"), true),
        (PathBuf::from("/proc/self/fd/1"), true),
        (link, true),
        (chain, true),
        (PathBuf::from("/dev/fd/3"), false),
        (dir.file("notes.txt", b"one\n"), false),
    ];
    for (path, refused) in rows {
        let origin = Arc::new(FileOrigin::new(path.clone()));
        let stamp = origin.stamp();
        let doc: Arc<dyn Document> =
            Arc::new(StreamDocument::new(mem(&["one"]), PlainStyler));
        let view = FileView::new(path.display().to_string(), doc)
            .with_origin(origin, stamp);
        let mut a = App::new(vec![view], opts_for(Preset::Default), (40, 10));
        let out = press(&mut a, "e");
        if refused {
            assert!(edits(&out).is_empty(), "{path:?}");
            assert_eq!(
                a.message(),
                Some("Can't edit standard input"),
                "{path:?}"
            );
        } else {
            let paths: Vec<PathBuf> =
                edits(&out).into_iter().map(|(p, _)| p).collect();
            assert_eq!(paths, [path]);
        }
    }
}
