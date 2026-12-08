//! `--generate-config-file`: writing the commented config file.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::Path;

use few_opts::TEMPLATE;
use few_stream::io_reason;

use crate::paint::{self, Kind};

/// Writes the template to `path` and returns the exit code. A file already
/// there is replaced only when `typed` (the answers of a person at a
/// terminal; `None` without one) says `y` or `Y` to the question.
pub(crate) fn generate(
    path: &Path,
    typed: Option<&mut dyn BufRead>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    if path.exists() {
        let Some(typed) = typed else {
            let name = path.display().to_string();
            paint::say(
                err,
                Kind::Stops,
                Some(&name),
                format_args!("few: {name} already exists"),
            );
            return 1;
        };
        if !confirmed(typed, err) {
            return 1;
        }
    }
    match write_whole(path) {
        Ok(()) => {
            let _ = writeln!(out, "Wrote {}", path.display());
            0
        }
        Err(e) => {
            let name = path.display().to_string();
            paint::say(
                err,
                Kind::Stops,
                Some(&name),
                format_args!("few: can't write {name}: {}", io_reason(&e)),
            );
            1
        }
    }
}

/// Asks whether to overwrite; only `y` or `Y` says yes. The question goes to
/// `ask` (standard error), so redirecting the output never swallows it.
fn confirmed(typed: &mut dyn BufRead, ask: &mut dyn Write) -> bool {
    let _ = write!(ask, "Overwrite? [y/N] ");
    let _ = ask.flush();
    let mut line = String::new();
    let read = typed.read_line(&mut line);
    if !matches!(read, Ok(n) if n > 0 && line.ends_with('\n')) {
        // The answer was cut short (a pipe closed, or no Enter): end the
        // line.
        let _ = writeln!(ask);
    }
    read.is_ok() && matches!(line.trim_end_matches(['\r', '\n']), "y" | "Y")
}

/// Puts the template at `path` in one step: it is written to a file beside it
/// and renamed over it, so no half-written file is ever there. Missing
/// folders are made; the new file gets the usual permissions. A symbolic link
/// at `path` stays a link: the file it points to is the one replaced.
fn write_whole(path: &Path) -> io::Result<()> {
    let target;
    let path = if path.is_symlink() {
        target = fs::canonicalize(path)?;
        target.as_path()
    } else {
        path
    };
    let folder = path.parent().unwrap_or(Path::new("."));
    // A file where the folder should be is left for opening the temporary
    // file to report ("Not a directory"); creating the folder would only say
    // "File exists".
    if !folder.exists() {
        fs::create_dir_all(folder)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = folder.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(TEMPLATE.as_bytes())
                .and_then(|()| file.sync_all())
        })
        .and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Cursor;
    use std::path::PathBuf;

    /// A temporary directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let path = std::env::temp_dir().join(format!(
                "few-config-file-{}-{tag}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Dir(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// `generate` into `path`, answering from `typed` (`None`: no terminal).
    fn run(path: &Path, typed: Option<&str>) -> (u8, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = typed.map(|t| Cursor::new(t.as_bytes().to_vec()));
        let code = generate(
            path,
            input.as_mut().map(|i| i as &mut dyn BufRead),
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn existing(tag: &str) -> (Dir, PathBuf) {
        let dir = Dir::new(tag);
        let path = dir.0.join("few.toml");
        fs::write(&path, "mine = 1\n").unwrap();
        (dir, path)
    }

    #[test]
    fn without_a_terminal_an_existing_file_is_left_alone() {
        let (_dir, path) = existing("no-terminal");
        let (code, out, err) = run(&path, None);
        assert_eq!(code, 1);
        assert_eq!(out, "");
        assert_eq!(err, format!("few: {} already exists\n", path.display()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine = 1\n");
    }

    #[test]
    fn on_a_terminal_only_y_overwrites() {
        for (typed, overwritten) in [
            ("y\n", true),
            ("Y\n", true),
            ("y\r\n", true),
            ("n\n", false),
            ("\n", false),
            ("yes\n", false),
            ("x\n", false),
        ] {
            let (_dir, path) = existing("asks");
            let (code, out, err) = run(&path, Some(typed));
            let prompt = "Overwrite? [y/N] ";
            let got = fs::read_to_string(&path).unwrap();
            if overwritten {
                assert_eq!(code, 0, "{typed:?}: {err}");
                assert_eq!(out, format!("Wrote {}\n", path.display()));
                assert_eq!(got, few_opts::TEMPLATE, "{typed:?}");
            } else {
                assert_eq!(code, 1, "{typed:?}");
                assert_eq!(out, "", "{typed:?}");
                assert_eq!(got, "mine = 1\n", "{typed:?}");
            }
            assert_eq!(err, prompt, "{typed:?}");
            assert_eq!(
                fs::read_dir(path.parent().unwrap()).unwrap().count(),
                1
            );
        }
    }

    #[test]
    fn a_path_that_cannot_be_written_is_said_and_leaves_nothing() {
        let dir = Dir::new("unwritable");
        // A file where the folder should be.
        let blocker = dir.0.join("few");
        fs::write(&blocker, "x").unwrap();
        let path = blocker.join("few.toml");
        let (code, out, err) = run(&path, None);
        assert_eq!(code, 1);
        assert_eq!(out, "");
        assert_eq!(
            err,
            format!("few: can't write {}: Not a directory\n", path.display())
        );
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "x");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_path_stays_a_link_and_its_target_is_replaced() {
        let dir = Dir::new("link");
        let kept = dir.0.join("dotfiles");
        fs::create_dir_all(&kept).unwrap();
        let target = kept.join("few.toml");
        fs::write(&target, "mine = 1\n").unwrap();
        let path = dir.0.join("few.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let (code, _, err) = run(&path, Some("y\n"));
        assert_eq!(code, 0, "{err}");
        assert!(path.is_symlink(), "the link is still a link");
        assert_eq!(fs::read_link(&path).unwrap(), target);
        assert_eq!(fs::read_to_string(&target).unwrap(), few_opts::TEMPLATE);
        assert_eq!(
            fs::read_dir(&kept).unwrap().count(),
            1,
            "no temp file left"
        );
    }
}
