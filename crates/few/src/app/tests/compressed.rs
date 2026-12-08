//! What a compressed file holds, unpacked as it is read: shown as a pipe
//! bringing it would be, said for what it is, never handed to an editor,
//! and unpacked anew from its start when it changes.

use std::path::Path;
use std::sync::mpsc;

use few_stream::Spool;

use super::colours::Dir;
use super::stdin::{info, plain_opts};
use super::*;
use crate::lessopen::Stopper;
use crate::origin::{FileOrigin, Highlighting};
use crate::run::Preprocess;
use crate::test_packed::fixture;

/// few's own unpacking, as the runtime has it run on a worker: every
/// spooler it starts tells each read at once on one channel, for file 0.
struct Rerun {
    rerun: Arc<dyn Preprocess>,
    tell: mpsc::Sender<AppEvent>,
    /// How far its spoolers read ahead, when not as few has them.
    ahead: Option<u64>,
}

impl Rerun {
    /// The unpacking, and where its spoolers tell.
    fn new() -> (Rerun, mpsc::Receiver<AppEvent>) {
        let (tell, told) = mpsc::channel();
        let rerun = crate::startup::unpacking_rerunner(&Highlighting::of(
            &plain_opts(),
        ));
        let ahead = None;
        (Rerun { rerun, tell, ahead }, told)
    }

    /// What unpacking the file at `path` from its start comes to.
    fn remake(&self, path: &Path) -> Remake {
        let spool = |spool: Spool, input| {
            let (tell, id) = (self.tell.clone(), spool.id());
            let spool = match self.ahead {
                Some(ahead) => spool.read_ahead(ahead),
                None => spool,
            };
            spool
                .report_every(Duration::ZERO)
                .start(input, move |report| {
                    let _ =
                        tell.send(crate::run::stream_event(0, id, report));
                })
        };
        let stopper = Stopper::default();
        self.rerun
            .remake(path, &stopper, &spool, &|| {})
            .expect("not stopped")
    }

    /// An app showing the compressed file at `path` as few shows the
    /// input shown first, unpacked again when it changes.
    fn showing(&self, path: &Path, size: (u16, u16)) -> App {
        let remake = self.remake(path);
        let stamp = remake.stamp.expect("stamped");
        let view = remake.shown.expect("it opens");
        let file = Arc::new(FileOrigin::new(path.to_path_buf()));
        let view = view.given_to(file, stamp, true, GivenTo::Unpacking);
        App::new(vec![view], plain_opts(), size)
    }
}

/// Hands app `a` what the spoolers tell, as the runtime would, until one
/// ended.
fn read_to_the_end(a: &mut App, told: &mpsc::Receiver<AppEvent>) {
    loop {
        let event = told
            .recv_timeout(Duration::from_secs(10))
            .expect("the spooler tells");
        let ended = matches!(event, AppEvent::StreamEnded { .. });
        feed(a, [event]);
        if ended {
            return;
        }
    }
}

#[test]
fn a_compressed_file_says_what_it_was_has_a_title_and_cannot_be_edited() {
    let dir = Dir::new("compressed-said");
    // Packed by gzip itself: 1511 bytes holding 2902.
    let path = dir.file(
        "notes.txt.gz",
        &fixture("few-unpack/tests/fixtures/notes.txt.gz"),
    );
    let (rerun, told) = Rerun::new();
    let mut a = rerun.showing(&path, (80, 10));
    // A file's name, while it is unpacked as for once it is.
    frame(&mut a);
    assert_eq!(a.take_title_text().as_deref(), Some("notes.txt.gz"));
    read_to_the_end(&mut a, &told);
    assert_eq!(info(&mut a, "Compressed").as_deref(), Some("gzip, 1.5 kB"));
    assert_eq!(info(&mut a, "Size").as_deref(), Some("2902 bytes"));
    // An editor would show the compressed bytes.
    let asked = press(&mut a, "e");
    assert!(
        !asked.iter().any(|c| matches!(c, Command::Edit { .. })),
        "{asked:?}"
    );
    assert_eq!(a.message(), Some("Can't edit a compressed file"));
}
