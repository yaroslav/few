//! The editor `e` opens the file shown in, and how it is told the line.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// How an editor is run on a file: the program and its arguments, and the
/// editor as the user wrote it (`$VISUAL` or `$EDITOR`), for messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorCall {
    /// The program run.
    pub program: OsString,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// The editor as written, or the one found when none was.
    pub shown: String,
    /// Whether the editor's program is there to start: a path to a program,
    /// or a name found on the search path. Taken as there where only the
    /// shell can tell (the value expands a variable or a command, or starts
    /// with `~`), and on Windows, where starting it says why it can't be.
    pub found: bool,
}

/// Editors told the line as `+N` before the file.
const PLUS_LINE: [&str; 14] = [
    "vi",
    "vim",
    "nvim",
    "view",
    "nano",
    "emacs",
    "emacsclient",
    "micro",
    "kak",
    "joe",
    "jed",
    "mg",
    "ne",
    "mcedit",
];

/// Editors told the line as `FILE:N`.
const COLON_LINE: [&str; 4] = ["hx", "helix", "subl", "zed"];

/// Editors told the line as `--goto FILE:N`.
const GOTO_LINE: [&str; 3] = ["code", "codium", "cursor"];

/// Looked for on the search path, in order, when neither `VISUAL` nor
/// `EDITOR` names an editor (`editor` is Debian's choice of one).
#[cfg(unix)]
const ON_PATH: &[&str] = &["editor", "nano", "vi"];
#[cfg(not(unix))]
const ON_PATH: &[&str] = &[];

/// The editor when none is named and none of [`ON_PATH`] is found (and so
/// not found itself, on Unix).
#[cfg(unix)]
const LAST_RESORT: &str = "vi";
#[cfg(not(unix))]
const LAST_RESORT: &str = "notepad";

/// How the editor is run on `file`, told `line` when there is one: the
/// editor is `$VISUAL`, else `$EDITOR` (as `var` reads them; empty counts as
/// unset), else the first of `editor`, `nano` and `vi` that `on_path` finds
/// (on Windows, `notepad`).
///
/// The value may carry arguments (`code --wait`). On Unix it is run by
/// `sh` as `sh -c '<value> "$@"' <value> ARGS…`, as git runs its editor,
/// so the shell reads the value but never the file's name; on Windows it is
/// split at spaces. Its program is its first word as the shell reads it
/// (quoted or escaped spaces kept), after any variables set for it
/// (`NAME=value`); one the shell expands (`$EDITOR_PROGRAM`) is asked of
/// the shell first. `found` says whether it is there: never when it expands
/// to no program, so the file is never run in its place. The line is
/// passed the way the editor takes it, known by the program's name (the
/// last part of its path); any other editor gets the file alone. A relative
/// name starting with `-` or `+` is given as `./NAME`, so it is never taken
/// for an option.
/// The editor the environment names: `$VISUAL`, else `$EDITOR`, a blank
/// value counting as unset.
fn chosen(var: &impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(var)
        .find(|value| !value.to_string_lossy().trim().is_empty())
}

/// The name of the program the environment's editor runs (the last part
/// of its path), when that can be told without a shell or a search of
/// `PATH`: none for no editor, or for one whose program a shell would
/// have to expand.
pub fn named(var: impl Fn(&str) -> Option<OsString>) -> Option<String> {
    let value = chosen(&var)?;
    match program(&value) {
        Program::Named(path) => Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        #[cfg(unix)]
        Program::Expanded => None,
        Program::Nothing => None,
    }
}

pub fn editor_call(
    var: impl Fn(&str) -> Option<OsString>,
    on_path: impl Fn(&str) -> bool,
    file: &Path,
    line: Option<u64>,
) -> EditorCall {
    let value = chosen(&var).unwrap_or_else(|| {
        let found = ON_PATH.iter().find(|name| on_path(name));
        OsString::from(found.copied().unwrap_or(LAST_RESORT))
    });
    let shown = value.to_string_lossy().into_owned();
    let program = match program(&value) {
        Program::Named(path) => Some(path),
        #[cfg(unix)]
        Program::Expanded => expanded_program(&value),
        Program::Nothing => None,
    };
    let found = program
        .as_deref()
        .is_some_and(|path| can_start(path, &on_path));
    let name = program
        .as_deref()
        .and_then(|path| Path::new(path).file_name());
    let name = name.unwrap_or_default().to_string_lossy();
    let (program, args) = command(&value, told(&name, file, line));
    EditorCall {
        program,
        args,
        shown,
        found,
    }
}

/// Why the editor did not start, where only the shell running it saw it,
/// by how the shell exited: 127, it found nothing by the name; 126, it
/// found something it may not run. Any other exit is the editor's own
/// (vim's `:cq` too). Without a shell (Windows), never.
#[must_use]
pub fn not_started(code: Option<i32>) -> Option<&'static str> {
    match code {
        Some(127) if cfg!(unix) => Some("not found"),
        Some(126) if cfg!(unix) => Some("not executable"),
        _ => None,
    }
}

/// What the editor called `name` is given after its own arguments: the
/// file, and the line its own way.
fn told(name: &str, file: &Path, line: Option<u64>) -> Vec<OsString> {
    let mut file = safe_name(file);
    match line {
        Some(n) if PLUS_LINE.contains(&name) => {
            vec![format!("+{n}").into(), file]
        }
        Some(n) if COLON_LINE.contains(&name) => {
            file.push(format!(":{n}"));
            vec![file]
        }
        Some(n) if GOTO_LINE.contains(&name) => {
            file.push(format!(":{n}"));
            vec!["--goto".into(), file]
        }
        _ => vec![file],
    }
}

/// `file` as an argument no editor takes for an option or a command.
fn safe_name(file: &Path) -> OsString {
    let first = file.as_os_str().as_encoded_bytes().first();
    if file.is_relative() && matches!(first, Some(b'-' | b'+')) {
        Path::new(".").join(file).into_os_string()
    } else {
        file.as_os_str().to_owned()
    }
}

/// The program that runs the editor `value` with `told`, and its arguments.
#[cfg(unix)]
fn command(value: &OsStr, told: Vec<OsString>) -> (OsString, Vec<OsString>) {
    let mut script = value.to_owned();
    script.push(" \"$@\"");
    let mut args = vec!["-c".into(), script, value.to_owned()];
    args.extend(told);
    ("sh".into(), args)
}

/// The program that runs the editor `value` with `told`, and its arguments.
#[cfg(not(unix))]
fn command(value: &OsStr, told: Vec<OsString>) -> (OsString, Vec<OsString>) {
    let value = value.to_string_lossy();
    let mut words = value
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(OsString::from);
    let program = words.next().unwrap_or_default();
    (program, words.chain(told).collect())
}

/// What few tells, without the shell, of the program an editor value
/// runs.
enum Program {
    /// Its path or name, quotes and backslashes taken off.
    Named(OsString),
    /// One the shell expands (a variable, a command, a `~`): only the shell
    /// tells what it is.
    #[cfg(unix)]
    Expanded,
    /// None: variables set and nothing run (the shell would run the file
    /// given it), or a quote left open.
    Nothing,
}

/// The program the editor `value` runs: its first word as the shell reads
/// it, after any variables set for it (`NAME=value`).
#[cfg(unix)]
fn program(value: &OsStr) -> Program {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut rest = value.as_bytes();
    loop {
        let Some(start) = rest.iter().position(|b| !b.is_ascii_whitespace())
        else {
            return Program::Nothing;
        };
        rest = &rest[start..];
        let assignment = is_assignment(rest);
        let Some(word) = shell_word(rest) else {
            return Program::Nothing;
        };
        rest = &rest[word.len..];
        if assignment {
            continue;
        }
        return if word.expands {
            Program::Expanded
        } else {
            Program::Named(OsString::from_vec(word.text))
        };
    }
}

/// The program the editor `value` runs as the shell expands it, after any
/// variables set for it, asked of the shell itself with nothing handed
/// over: `None` when it expands to no program (the shell would run the file
/// given it in the editor's place) or the shell fails. Whatever the value
/// runs before its program (a `$(…)` to expand, a command before a `;`)
/// runs here, and again when the editor runs. A variable set for the
/// editor whose value holds a space is split here, though the shell
/// running the editor keeps it whole, so such a value can still name no
/// program and be taken for one.
#[cfg(unix)]
fn expanded_program(value: &OsStr) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    use std::process::{Command, Stdio};
    const FIRST_WORD: &str = concat!(
        r#"eval "set -- $1"; while [ $# -gt 0 ]; do case $1 in "#,
        r#"[A-Za-z_]*=*) shift ;; *) break ;; esac; done; printf %s "$1""#,
    );
    let out = Command::new("sh")
        .args(["-c", FIRST_WORD, "sh"])
        .arg(value)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (out.status.success() && !out.stdout.is_empty())
        .then(|| OsString::from_vec(out.stdout))
}

/// The program the editor `value` runs: its first word, as it is split.
#[cfg(not(unix))]
fn program(value: &OsStr) -> Program {
    let value = value.to_string_lossy();
    value
        .split(' ')
        .find(|w| !w.is_empty())
        .map_or(Program::Nothing, |w| Program::Named(w.into()))
}

/// Whether the shell word starting `bytes` sets a variable: a name, then
/// `=`.
#[cfg(unix)]
fn is_assignment(bytes: &[u8]) -> bool {
    let name = bytes
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    name > 0 && !bytes[0].is_ascii_digit() && bytes.get(name) == Some(&b'=')
}

/// A word as the shell reads it.
#[cfg(unix)]
struct Word {
    /// Its text, quotes and backslashes taken off.
    text: Vec<u8>,
    /// Whether the shell expands part of it (a variable, a command, a `~`).
    expands: bool,
    /// The bytes it takes.
    len: usize,
}

/// The shell word starting `bytes` (which starts with no blank); `None`
/// for a quote left open or a backslash at the end.
#[cfg(unix)]
fn shell_word(bytes: &[u8]) -> Option<Word> {
    let mut text = Vec::new();
    let mut expands = bytes.first() == Some(&b'~');
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\'' => {
                let end = i
                    + 1
                    + bytes[i + 1..].iter().position(|&c| c == b'\'')?;
                text.extend_from_slice(&bytes[i + 1..end]);
                i = end + 1;
            }
            b'"' => {
                i += 1;
                loop {
                    let c = *bytes.get(i)?;
                    i += 1;
                    match c {
                        b'"' => break,
                        b'\\' => {
                            let next = *bytes.get(i)?;
                            i += 1;
                            if !matches!(next, b'$' | b'`' | b'"' | b'\\') {
                                text.push(b'\\');
                            }
                            text.push(next);
                        }
                        c => {
                            expands |= matches!(c, b'$' | b'`');
                            text.push(c);
                        }
                    }
                }
            }
            b'\\' => {
                text.push(*bytes.get(i + 1)?);
                i += 2;
            }
            // A command the shell runs, kept whole.
            b'`' => {
                let end =
                    i + 1 + bytes[i + 1..].iter().position(|&c| c == b'`')?;
                text.extend_from_slice(&bytes[i..=end]);
                expands = true;
                i = end + 1;
            }
            b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')' => break,
            b if b.is_ascii_whitespace() => break,
            b => {
                expands |= b == b'$';
                text.push(b);
                i += 1;
            }
        }
    }
    Some(Word {
        text,
        expands,
        len: i,
    })
}

/// Whether `program` is there to start: a path to a program, or a name
/// `on_path` finds.
#[cfg(unix)]
fn can_start(program: &OsStr, on_path: impl Fn(&str) -> bool) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if program.as_bytes().contains(&b'/') {
        is_program(Path::new(program))
    } else {
        program.to_str().is_none_or(on_path)
    }
}

/// Starting the program says why it can't be, here.
#[cfg(not(unix))]
fn can_start(_: &OsStr, _: impl Fn(&str) -> bool) -> bool {
    true
}

/// Whether `name` is a program on the search path (`PATH`).
pub fn on_path(name: &str) -> bool {
    in_dirs(std::env::var_os("PATH").as_deref(), name)
}

/// Whether `name` is a program in one of the directories of the search
/// path `path`: a file that may be run.
fn in_dirs(path: Option<&OsStr>, name: &str) -> bool {
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| is_program(&dir.join(name)))
    })
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| {
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    })
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A temporary directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Dir {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("few-editor-{}-{n}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Dir(path)
        }

        /// A script that records the name it was run by and its arguments,
        /// put in the directory under each of `names`.
        fn recorders(names: &[&str]) -> Dir {
            let dir = Dir::new();
            let script = dir.0.join("record");
            fs::write(
                &script,
                "#!/bin/sh\n\
                 { printf '%s\\0' \"${0##*/}\"; for a in \"$@\"; do printf \
                 '%s\\0' \"$a\"; done; } \
                 > \"$RECORD\"\n",
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
                .unwrap();
            for name in names {
                std::os::unix::fs::symlink(&script, dir.0.join(name))
                    .unwrap();
            }
            dir
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).display().to_string()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// An environment with `vars` set and nothing else.
    fn env<'a>(
        vars: &'a [(&str, &str)],
    ) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    /// Runs `call` as few runs it, in `dir`, with `dir` first on the
    /// search path: the editor's name, then its arguments, as it got them.
    fn run(call: &EditorCall, dir: &Dir) -> Vec<OsString> {
        let record = dir.0.join("recorded");
        let _ = fs::remove_file(&record);
        let status = Command::new(&call.program)
            .args(&call.args)
            .current_dir(&dir.0)
            .env("PATH", format!("{}:/bin:/usr/bin", dir.0.display()))
            .env("RECORD", &record)
            .status()
            .unwrap();
        assert!(status.success(), "{call:?}");
        let bytes = fs::read(&record).unwrap();
        let bytes = bytes.strip_suffix(b"\0").unwrap_or(&bytes);
        bytes
            .split(|&b| b == 0)
            .map(|arg| OsStr::from_bytes(arg).to_owned())
            .collect()
    }

    fn strings(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_editor_is_visual_then_editor_then_the_first_found_on_path() {
        let dir = Dir::recorders(&["vim", "nano", "vi", "editor", "emacs"]);
        let file = Path::new("notes.txt");
        /// VISUAL, EDITOR, the programs on the search path, the editor run.
        type Row = (
            Option<&'static str>,
            Option<&'static str>,
            &'static [&'static str],
            &'static str,
        );
        let rows: [Row; 9] = [
            (Some("vim"), Some("nano"), &["vi"], "vim"),
            (None, Some("emacs -nw"), &["vi"], "emacs -nw"),
            // An empty value, or one of spaces alone, counts as unset.
            (Some(""), Some("nano"), &[], "nano"),
            (Some("  "), Some("nano"), &[], "nano"),
            (None, Some(""), &["vi"], "vi"),
            // Neither set: the first on the path of editor, nano and vi.
            (None, None, &["vi"], "vi"),
            (None, None, &["vi", "nano"], "nano"),
            (None, None, &["vi", "nano", "editor"], "editor"),
            // None there: vi all the same.
            (None, None, &[], "vi"),
        ];
        for (visual, editor, on_path, want) in rows {
            let vars: Vec<(&str, &str)> =
                [("VISUAL", visual), ("EDITOR", editor)]
                    .into_iter()
                    .filter_map(|(name, value)| Some((name, value?)))
                    .collect();
            let call = editor_call(
                env(&vars),
                |name| on_path.contains(&name),
                file,
                None,
            );
            let ctx = format!("{visual:?} {editor:?} {on_path:?}");
            assert_eq!(call.shown, want, "{ctx}");
            let name = want.split(' ').next().unwrap();
            assert_eq!(run(&call, &dir)[0], name, "{ctx}");
        }
    }

    #[test]
    fn each_kind_of_editor_is_given_the_line_its_own_way() {
        let dir = Dir::recorders(&["vim", "hx", "code", "myedit"]);
        let file = Path::new("notes.txt");
        let hx = dir.path("hx");
        // (the editor, the line, what it gets after its name)
        let rows = [
            ("vim", Some(12), &["+12", "notes.txt"][..]),
            // By the last part of its path.
            (hx.as_str(), Some(12), &["notes.txt:12"]),
            ("code", Some(12), &["--goto", "notes.txt:12"]),
            ("myedit", Some(12), &["notes.txt"]),
            ("vim", None, &["notes.txt"]),
            ("code", None, &["notes.txt"]),
            // After the variables set for it.
            (
                "NVIM_APPNAME=work TERM='xterm 256' vim",
                Some(12),
                &["+12", "notes.txt"],
            ),
            // A program the shell expands, by the name it expands to.
            ("\"$(printf hx)\"", Some(12), &["notes.txt:12"]),
        ];
        for (editor, line, want) in rows {
            let call = editor_call(
                env(&[("EDITOR", editor)]),
                |_| false,
                file,
                line,
            );
            assert_eq!(
                run(&call, &dir)[1..],
                strings(want),
                "{editor} {line:?}"
            );
        }
    }

    #[test]
    fn a_file_name_reaches_the_editor_as_one_argument_whatever_it_holds() {
        let dir = Dir::recorders(&["vim", "hx"]);
        // (the file, what the editor is given for it)
        let rows: [(&[u8], &[u8]); 7] = [
            (b"it's a \"$x\" `y`.txt", b"it's a \"$x\" `y`.txt"),
            (
                b"$(touch pwned); two  spaces\n.txt",
                b"$(touch pwned); two  spaces\n.txt",
            ),
            (b"caf\xe9 \\ *.txt", b"caf\xe9 \\ *.txt"),
            (b"/var/tmp/-notes.txt", b"/var/tmp/-notes.txt"),
            // Never taken for an option or a command to run.
            (b"-notes.txt", b"./-notes.txt"),
            (b"+12", b"./+12"),
            (b"--goto", b"./--goto"),
        ];
        for (name, want) in rows {
            let file = Path::new(OsStr::from_bytes(name));
            let want = OsStr::from_bytes(want);
            let vim = editor_call(
                env(&[("EDITOR", "vim")]),
                |_| false,
                file,
                Some(7),
            );
            assert_eq!(
                run(&vim, &dir)[1..],
                [OsString::from("+7"), want.to_owned()],
                "{file:?}"
            );
            let hx = editor_call(
                env(&[("EDITOR", "hx")]),
                |_| false,
                file,
                Some(7),
            );
            let mut at_line = want.to_owned();
            at_line.push(":7");
            assert_eq!(run(&hx, &dir)[1..], [at_line], "{file:?}");
        }
        assert!(
            !dir.0.join("pwned").exists(),
            "the shell ran part of a name"
        );
    }
}
