//! Work a document does beside the viewer, and how it reports progress.

use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// A report from a document's background work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Sent from each background thread before it does work, so the
    /// receiver can prepare that thread (e.g. make its panics recoverable).
    /// Work done inline on the caller's thread never sends it.
    Started,
    /// Lines are counted up to byte `upto` of `total`.
    Indexed {
        /// Bytes counted so far.
        upto: u64,
        /// Bytes in the document.
        total: u64,
    },
    /// The styler's state is known up to byte `upto` of `total`: blocks
    /// starting before it are styled with the state everything before them
    /// leaves. Block ids are first bytes here, so they compare with `upto`; a
    /// highlighter's first report lies at or before every block styled from a
    /// guess (see
    /// [`Document::start_styling`](crate::Document::start_styling)).
    Styled {
        /// Bytes the state is known for.
        upto: u64,
        /// Bytes in the document.
        total: u64,
    },
    /// The work stopped with this message.
    Failed(String),
    /// The blocks with ids in `blocks` were made anew (a page's text was
    /// read): what they hold changed, and so may how many blocks follow the
    /// first of them. A viewer lays them out again, and draws them again
    /// where they show.
    Remade {
        /// The ids of the blocks made anew.
        blocks: Range<u64>,
    },
}

/// Where background work sends its [`Progress`]; called from any thread.
pub type Notify = Arc<dyn Fn(Progress) + Send + Sync>;

/// A background worker; dropping it cancels the work and joins its thread.
#[must_use = "dropping a Background cancels its work and waits for it"]
pub struct Background {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Called once the work is cancelled, before its thread is joined.
    wake: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Background {
    /// Runs `work` on a new thread named `name`; `work` stops soon after the
    /// flag it gets is set.
    ///
    /// # Errors
    ///
    /// When the thread cannot be spawned.
    pub fn spawn(
        name: &str,
        work: impl FnOnce(&AtomicBool) + Send + 'static,
    ) -> io::Result<Background> {
        Background::spawned(
            std::thread::Builder::new().name(name.to_owned()),
            work,
        )
    }

    /// Runs `work` as [`spawn`](Background::spawn) does, on a thread with
    /// `stack_bytes` of stack: for work that recurses deep, such as reading a
    /// document whose parts nest.
    ///
    /// # Errors
    ///
    /// When the thread cannot be spawned.
    pub fn spawn_with_stack(
        name: &str,
        stack_bytes: usize,
        work: impl FnOnce(&AtomicBool) + Send + 'static,
    ) -> io::Result<Background> {
        let builder = std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(stack_bytes);
        Background::spawned(builder, work)
    }

    fn spawned(
        builder: std::thread::Builder,
        work: impl FnOnce(&AtomicBool) + Send + 'static,
    ) -> io::Result<Background> {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let thread = builder.spawn(move || work(&flag))?;
        Ok(Background {
            cancel,
            thread: Some(thread),
            wake: None,
        })
    }

    /// This worker, `wake` called when it is dropped, once the flag its work
    /// gets is set and before its thread is joined: for work that waits for
    /// something to do, so it sees the flag at once. `wake` should take the
    /// lock the work checks the flag under.
    pub fn waking(
        mut self,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Background {
        self.wake = Some(Box::new(wake));
        self
    }

    /// Work that already ran to its end on the caller's thread.
    pub fn finished() -> Background {
        Background {
            cancel: Arc::new(AtomicBool::new(false)),
            thread: None,
            wake: None,
        }
    }

    /// Whether the work has ended.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(wake) = &self.wake {
            wake();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
