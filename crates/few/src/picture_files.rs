//! Where few writes the pictures a kitty terminal reads from files.
//!
//! A terminal that reads a picture from a file it is told to delete
//! (kitty's `t=t`) takes it without the pixels going through the terminal
//! compressed and in base64. few writes each such file new, readable by
//! its user alone, in the system's temporary directory, named
//! `tty-graphics-protocol-few-<pid>-<n>.rgba`: kitty and Ghostty delete
//! only files whose path holds `tty-graphics-protocol`. A file sent
//! belongs to the terminal, which deletes it; few deletes every file it
//! never sent, as it drops it, and those still held as it quits.
//!
//! How pictures go to the terminal is decided once a session: through
//! files once the terminal said it read one, through the terminal itself
//! until then, and for the rest of the session once a file can't be
//! written or the terminal answers a file with an error.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use few_graphics::RawPixels;

/// Names tried for one file, one after another, when names are taken.
const TRIES: u32 = 16;

/// What a file is written through: a picture's tiles are tens of
/// megabytes.
const WRITE_BUFFER: usize = 1 << 20;

/// How pictures go to the terminal this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending {
    /// Not answered yet: pictures go through the terminal.
    Unknown,
    /// The terminal reads files: pictures go through them.
    Files,
    /// Through the terminal, for the rest of the session.
    Direct,
}

impl Sending {
    fn of(code: u8) -> Sending {
        match code {
            0 => Sending::Unknown,
            1 => Sending::Files,
            _ => Sending::Direct,
        }
    }

    fn code(self) -> u8 {
        match self {
            Sending::Unknown => 0,
            Sending::Files => 1,
            Sending::Direct => 2,
        }
    }
}

/// Where few writes the pictures kitty reads from files, and how pictures
/// go to the terminal this session. Clones share the names given out, the
/// files held and how pictures go.
#[derive(Clone)]
pub struct PictureFiles {
    shared: Arc<Shared>,
}

struct Shared {
    dir: PathBuf,
    pid: u32,
    /// The number the next name takes.
    next: AtomicU64,
    /// [`Sending`], as its code.
    sending: AtomicU8,
    held: Mutex<Held>,
}

/// The files written and neither handed over nor deleted yet.
#[derive(Default)]
struct Held {
    paths: HashSet<PathBuf>,
    /// Few quits: nothing more is written.
    closed: bool,
}

impl Shared {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PictureFiles {
    /// Files in the system's temporary directory, named for this process.
    pub fn in_temp_dir() -> PictureFiles {
        PictureFiles::in_dir(std::env::temp_dir(), std::process::id())
    }

    /// Files in `dir`, named for process `pid`.
    pub fn in_dir(dir: PathBuf, pid: u32) -> PictureFiles {
        PictureFiles {
            shared: Arc::new(Shared {
                dir,
                pid,
                next: AtomicU64::new(1),
                sending: AtomicU8::new(Sending::Unknown.code()),
                held: Mutex::new(Held::default()),
            }),
        }
    }

    /// How pictures go to the terminal now.
    pub fn sending(&self) -> Sending {
        Sending::of(self.shared.sending.load(Ordering::Acquire))
    }

    /// The terminal read a file: pictures go through files from now on,
    /// unless they already go through the terminal for good.
    pub fn files_confirmed(&self) {
        let _ = self.shared.sending.compare_exchange(
            Sending::Unknown.code(),
            Sending::Files.code(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Pictures go through the terminal for the rest of the session.
    pub fn direct(&self) {
        let direct = Sending::Direct.code();
        self.shared.sending.store(direct, Ordering::Release);
    }

    /// Writes `pixels` to a new file (see [`PictureFiles::write_bytes`]).
    pub fn write(&self, pixels: &RawPixels<'_>) -> io::Result<PictureFile> {
        self.write_with(|out| pixels.write_to(out))
    }

    /// Writes `bytes` to a new file named
    /// `tty-graphics-protocol-few-<pid>-<n>.rgba`, created new (a name
    /// already taken is passed over for the next, at most 16 times),
    /// readable and writable by its owner alone. A file left half written
    /// is deleted.
    pub fn write_bytes(&self, bytes: &[u8]) -> io::Result<PictureFile> {
        self.write_with(|out| out.write_all(bytes))
    }

    /// A new file, `write` filling it.
    fn write_with(
        &self,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<PictureFile> {
        let (file, created) = self.create()?;
        let mut out = BufWriter::with_capacity(WRITE_BUFFER, file);
        // Dropped on an error: the file goes.
        write(&mut out)?;
        out.flush()?;
        Ok(created)
    }

    /// Creates the next file, new, and holds it: while it is held, quitting
    /// deletes it.
    fn create(&self) -> io::Result<(File, PictureFile)> {
        let shared = &self.shared;
        let mut held = shared.held();
        if held.closed {
            return Err(io::Error::other("few is quitting"));
        }
        let mut last = None;
        for _ in 0..TRIES {
            let n = shared.next.fetch_add(1, Ordering::Relaxed);
            let name =
                format!("tty-graphics-protocol-few-{}-{n}.rgba", shared.pid);
            let path = shared.dir.join(name);
            match new_file(&path) {
                Ok(file) => {
                    held.paths.insert(path.clone());
                    let created = PictureFile {
                        path,
                        handed_over: false,
                        shared: Arc::clone(shared),
                    };
                    return Ok((file, created));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    last = Some(e)
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| io::ErrorKind::AlreadyExists.into()))
    }

    /// few quits: every file written and not handed over is deleted (one a
    /// worker is still writing too), nothing more is written, and pictures
    /// go through the terminal.
    pub fn close(&self) {
        self.direct();
        let mut held = self.shared.held();
        held.closed = true;
        for path in held.paths.drain() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Opens `path` for writing, a new file readable and writable by its owner
/// alone.
fn new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// A file few wrote for the terminal: deleted when dropped, unless it was
/// handed over.
pub struct PictureFile {
    path: PathBuf,
    handed_over: bool,
    shared: Arc<Shared>,
}

impl PictureFile {
    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its path as a command names it.
    pub fn path_bytes(&self) -> &[u8] {
        self.path.as_os_str().as_encoded_bytes()
    }

    /// Its transmission went out: the terminal deletes it, few never
    /// does.
    pub fn hand_over(mut self) {
        self.handed_over = true;
    }
}

impl std::fmt::Debug for PictureFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PictureFile").field(&self.path).finish()
    }
}

impl Drop for PictureFile {
    fn drop(&mut self) {
        let mut held = self.shared.held();
        // Gone already when few quit while it was held.
        if held.paths.remove(&self.path) && !self.handed_over {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use few_doc::RgbaImage;
    use few_graphics::{KittyImage, RawPixels, Transfer};

    use super::*;

    /// A directory of its own for a test, gone with it.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Dir {
            static MADE: AtomicU32 = AtomicU32::new(0);
            let n = MADE.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir()
                .join(format!("few-picture-files-{pid}-{n}"));
            fs::create_dir_all(&path).unwrap();
            Dir(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Picture files in `dir`, for process 4242.
    fn files_in(dir: &Dir) -> PictureFiles {
        PictureFiles::in_dir(dir.0.clone(), 4242)
    }

    /// A picture `w`×`h` px whose every byte says where it is.
    fn picture(w: u32, h: u32) -> RgbaImage {
        RgbaImage {
            width: w,
            height: h,
            pixels: (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect(),
        }
    }

    /// `img`'s raw pixels as kitty reads them: shown at its own size in
    /// cells of 1×1 px, one tile.
    fn raw(img: &RgbaImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut write = |px: &RawPixels<'_>| {
            px.write_to(&mut bytes)?;
            Ok(b"/f".to_vec())
        };
        let size = (img.width, img.height);
        let cols = u16::try_from(img.width).unwrap();
        KittyImage::scaled_by(
            1,
            img,
            size,
            (1, 1),
            cols,
            img.height,
            Transfer::Files(&mut write),
        )
        .unwrap();
        bytes
    }

    /// `img` written by `files`, one file for its one tile.
    fn written(files: &PictureFiles, img: &RgbaImage) -> PictureFile {
        let mut file = None;
        let mut write = |px: &RawPixels<'_>| {
            let f = files.write(px)?;
            let path = f.path_bytes().to_vec();
            file = Some(f);
            Ok(path)
        };
        let size = (img.width, img.height);
        let cols = u16::try_from(img.width).unwrap();
        KittyImage::scaled_by(
            1,
            img,
            size,
            (1, 1),
            cols,
            img.height,
            Transfer::Files(&mut write),
        )
        .unwrap();
        file.expect("a file")
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_picture_file_is_new_named_and_readable_by_its_owner_alone() {
        let dir = Dir::new();
        let files = files_in(&dir);
        let (one, two) = (picture(3, 2), picture(5, 4));
        let first = written(&files, &one);
        let second = written(&files, &two);
        let test = files.write_bytes(&[1, 2, 3, 4]).unwrap();
        let name = |f: &PictureFile| {
            f.path().file_name().unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(
            [name(&first), name(&second), name(&test)],
            [
                "tty-graphics-protocol-few-4242-1.rgba",
                "tty-graphics-protocol-few-4242-2.rgba",
                "tty-graphics-protocol-few-4242-3.rgba",
            ]
        );
        assert_eq!(first.path().parent(), Some(&*dir.0));
        assert_eq!(
            first.path_bytes(),
            first.path().as_os_str().as_encoded_bytes()
        );
        assert_eq!(fs::read(first.path()).unwrap(), raw(&one));
        assert_eq!(fs::read(second.path()).unwrap(), raw(&two));
        assert_eq!(fs::read(test.path()).unwrap(), [1, 2, 3, 4]);
        #[cfg(unix)]
        for f in [&first, &second, &test] {
            assert_eq!(mode(f.path()), 0o600, "{}", name(f));
        }
    }

    #[test]
    fn a_name_already_taken_is_passed_over_never_written_over() {
        let dir = Dir::new();
        let taken = |n: u32| {
            dir.0
                .join(format!("tty-graphics-protocol-few-4242-{n}.rgba"))
        };
        fs::write(taken(1), b"theirs").unwrap();
        fs::write(taken(2), b"theirs").unwrap();
        let files = files_in(&dir);
        let mine = files.write_bytes(b"mine").unwrap();
        assert_eq!(mine.path(), taken(3));
        assert_eq!(fs::read(taken(1)).unwrap(), b"theirs");
        assert_eq!(fs::read(taken(2)).unwrap(), b"theirs");
        assert_eq!(fs::read(taken(3)).unwrap(), b"mine");
        // Sixteen taken in a row: it gives up, writing over none.
        for n in 4..20 {
            fs::write(taken(n), b"theirs").unwrap();
        }
        let refused = files.write_bytes(b"mine").unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::AlreadyExists);
        for n in 4..20 {
            assert_eq!(fs::read(taken(n)).unwrap(), b"theirs", "{n}");
        }
        // The next name past them is free.
        let past = files.write_bytes(b"mine").unwrap();
        assert_eq!(past.path(), taken(20));
    }
}
