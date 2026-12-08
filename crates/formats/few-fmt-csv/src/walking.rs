//! The walk through a table's records as few runs it: on a thread of its
//! own once there is much to walk, its panics caught, and its failures said
//! in the words a line count has.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use csvwalker::CsvWalker;
use few_doc::{Background, Notify, Progress, catch_panic};
use few_stream::{io_reason, panic_message};

use crate::store::Store;

/// Up to this many bytes left to walk are walked on the caller's thread: it
/// takes microseconds, and nothing is left running behind the handle.
const INLINE_WALK_MAX: u64 = 64 * 1024;

/// Starts walking `walker`'s records from where it got, as
/// [`CsvWalker::walk`] does: on the caller's thread when at most 64 KiB are
/// left, so the handle comes back finished; otherwise on a thread of its own,
/// named `few-index`, which sends [`Progress::Started`] first. Dropping the
/// handle stops the walk; the next one goes on from where it got. `None` when
/// no thread could be started.
///
/// It says how far it got as [`Progress::Indexed`], when the walk does. It
/// fails in the words the line count of a text file has: a read error is
/// [`Progress::Failed`] with the error's reason, a panic `"Counting lines
/// failed: …"`; what was found before either stays. A walk under way when the
/// walker is reset says nothing more.
///
/// One walk per walker at a time: drop the handle of a walk under way (which
/// stops it) before starting another. Of two at once, the one behind keeps
/// nothing of what it finds and ends without a word, so the end of the bytes
/// may go untold.
pub(crate) fn start_walk(
    walker: Arc<CsvWalker<Store>>,
    notify: Notify,
) -> Option<Background> {
    if walker.unwalked() <= INLINE_WALK_MAX {
        walk_told(&walker, &AtomicBool::new(false), &*notify);
        return Some(Background::finished());
    }
    Background::spawn("few-index", move |cancel| {
        notify(Progress::Started);
        walk_told(&walker, cancel, &*notify);
    })
    .ok()
}

/// Walks as [`CsvWalker::walk`] does, telling `notify` how far it got and why
/// it failed, if it did.
fn walk_told(
    walker: &CsvWalker<Store>,
    cancel: &AtomicBool,
    notify: &dyn Fn(Progress),
) {
    // A panic is told only while the bytes are still the ones the walk went
    // through.
    let generation = walker.generation();
    let walked = catch_panic(|| {
        walker.walk(cancel, |p| {
            notify(Progress::Indexed {
                upto: p.upto,
                total: p.len,
            });
        })
    });
    match walked {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => notify(Progress::Failed(io_reason(&e))),
        Err(panic) if walker.generation() == generation => {
            notify(Progress::Failed(format!(
                "Counting lines failed: {}",
                panic_message(&*panic)
            )))
        }
        Err(_) => {}
    }
}
