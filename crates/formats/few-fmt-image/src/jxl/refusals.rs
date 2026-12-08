//! Telling that jxl-oxide's count of what it allocates for pictures refused
//! an allocation.
//!
//! The decoder returns the refusal as an error, but not always: when it
//! stops a frame at the refused part, the parts after it fail too, and the
//! error it returns can be one of theirs ("previous parsing errored"). Its
//! count says each refusal in a trace event, though: listening to its
//! events while it decodes tells for sure.

use std::fmt::Debug;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};

/// Where the count's events come from.
const COUNT: &str = "jxl_grid::alloc_tracker";

/// What the count says when it refuses.
const REFUSED: &str = "Allocation failed";

/// Runs `decode` on this thread, and says whether the decoder's count
/// refused an allocation meanwhile.
pub(super) fn watching<T>(decode: impl FnOnce() -> T) -> (T, bool) {
    let refused = Arc::new(AtomicBool::new(false));
    let listener = Listener(Arc::clone(&refused));
    let decoded = tracing::subscriber::with_default(listener, decode);
    (decoded, refused.load(Ordering::Relaxed))
}

/// Listens to the count's events only; every other event and span stays
/// off.
struct Listener(Arc<AtomicBool>);

impl Subscriber for Listener {
    fn register_callsite(
        &self,
        metadata: &'static Metadata<'static>,
    ) -> Interest {
        if self.enabled(metadata) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event() && metadata.target() == COUNT
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut said = Refusal(false);
        event.record(&mut said);
        if said.0 {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Whether an event's message is the refusal.
struct Refusal(bool);

impl Visit for Refusal {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0 |= field.name() == "message" && value == REFUSED;
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0 |=
            field.name() == "message" && format!("{value:?}") == REFUSED;
    }
}
