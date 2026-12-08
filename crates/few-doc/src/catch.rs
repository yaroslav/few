//! Catching a panic where it happens, so that whoever handles panics for the
//! whole thread (a panic hook putting the terminal back) can tell it is
//! caught and leave it to be reported from there; and marking code in which
//! a panic can't be caught at all, because it aborts the process.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::thread::LocalKey;

thread_local! {
    /// How many [`catch_panic`] calls the thread is inside.
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    /// How many [`cannot_unwind`] calls the thread is inside.
    static UNWINDLESS: Cell<u32> = const { Cell::new(0) };
}

/// Leaves a [`catch_panic`] or [`cannot_unwind`] call, however it ends.
struct Inside(&'static LocalKey<Cell<u32>>);

impl Inside {
    fn enter(depth: &'static LocalKey<Cell<u32>>) -> Inside {
        depth.with(|n| n.set(n.get() + 1));
        Inside(depth)
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        self.0.with(|n| n.set(n.get() - 1));
    }
}

/// Runs `f`, catching a panic in it, for code that reports its panics itself
/// (a styler's, say). While `f` runs, [`panic_is_caught`] says so on the
/// calling thread, and only there.
///
/// # Errors
///
/// The panic's payload, when `f` panicked.
pub fn catch_panic<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    let _inside = Inside::enter(&CATCHING);
    catch_unwind(AssertUnwindSafe(f))
}

/// Name prefixes of threads every panic on which is caught: threads a
/// library starts for its own work, whose caller notices when they stop.
static CAUGHT_THREADS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Counts every panic on a thread whose name starts with `prefix` as caught
/// (see [`panic_is_caught`]): for threads a library starts for its own work,
/// whose panics its caller notices without being told (the work never
/// ends, and is waited for only so long). Registering a prefix again does
/// nothing.
pub fn catch_panics_on_threads_named(prefix: &'static str) {
    let mut prefixes =
        CAUGHT_THREADS.lock().unwrap_or_else(|e| e.into_inner());
    if !prefixes.contains(&prefix) {
        prefixes.push(prefix);
    }
}

/// Whether a panic on the calling thread now would be caught: by
/// [`catch_panic`], or because the thread's name starts with a prefix given
/// to [`catch_panics_on_threads_named`]. Safe to call from a panic hook.
#[must_use]
pub fn panic_is_caught() -> bool {
    CATCHING.try_with(Cell::get).is_ok_and(|n| n > 0) || on_a_caught_thread()
}

fn on_a_caught_thread() -> bool {
    let current = std::thread::current();
    let Some(name) = current.name() else {
        return false;
    };
    // Never waits: a panic while the list is being changed is not caught.
    CAUGHT_THREADS.try_lock().is_ok_and(|prefixes| {
        prefixes.iter().any(|prefix| name.starts_with(prefix))
    })
}

/// Runs `f`, code in which a panic aborts the process rather than unwinding:
/// a call into a library through its C interface, which a panic can't
/// leave. While `f` runs, [`panic_aborts`] says so on the calling thread,
/// and only there, so that a panic hook can put things back (the terminal)
/// before the process ends, whoever would otherwise have caught the panic.
pub fn cannot_unwind<R>(f: impl FnOnce() -> R) -> R {
    let _inside = Inside::enter(&UNWINDLESS);
    f()
}

/// Whether a panic on the calling thread now would abort the process,
/// inside [`cannot_unwind`]. Safe to call from a panic hook.
#[must_use]
pub fn panic_aborts() -> bool {
    UNWINDLESS.try_with(Cell::get).is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_caught_or_aborts_only_inside_its_scope_on_its_own_thread() {
        assert!(!panic_is_caught());
        assert_eq!(catch_panic(panic_is_caught).ok(), Some(true));
        // Leaving an inner call keeps the outer one's.
        let nested = catch_panic(|| {
            let _ = catch_panic(|| ());
            panic_is_caught()
        });
        assert_eq!(nested.ok(), Some(true));
        // Another thread's panics are not caught here.
        let elsewhere = catch_panic(|| {
            std::thread::spawn(panic_is_caught).join().unwrap()
        });
        assert_eq!(elsewhere.ok(), Some(false));
        // A panic caught is over: the next one is not.
        let caught = catch_panic(|| panic!("caught"));
        assert_eq!(
            *caught.unwrap_err().downcast::<&str>().unwrap(),
            "caught"
        );
        assert!(!panic_is_caught());

        {
            let on = |name: &str| {
                std::thread::Builder::new()
                    .name(name.to_owned())
                    .spawn(panic_is_caught)
                    .unwrap()
                    .join()
                    .unwrap()
            };
            assert!(!on("decoder-worker-1"));
            catch_panics_on_threads_named("decoder-worker-");
            catch_panics_on_threads_named("decoder-worker-");
            assert!(on("decoder-worker-1"));
            assert!(on("decoder-worker-"));
            // Only names that start with it, and never an unnamed thread.
            assert!(!on("decoder-work"));
            assert!(!on("my-decoder-worker-1"));
            assert!(!std::thread::spawn(panic_is_caught).join().unwrap());
            assert!(!panic_is_caught(), "the test's own thread");
        }

        {
            assert!(!panic_aborts());
            assert!(cannot_unwind(panic_aborts));
            assert_eq!(cannot_unwind(|| 7), 7);
            // Leaving an inner scope keeps the outer one's.
            assert!(cannot_unwind(|| {
                cannot_unwind(|| ());
                panic_aborts()
            }));
            // Another thread's panics don't abort here.
            assert!(!cannot_unwind(|| std::thread::spawn(panic_aborts)
                .join()
                .unwrap()));
            // A Rust panic that does unwind out of the scope leaves it.
            assert!(
                catch_panic(|| cannot_unwind(|| panic!("unwound"))).is_err()
            );
            assert!(!panic_aborts());
            // Caught and aborting are told apart.
            assert!(!cannot_unwind(panic_is_caught));
            assert!(!catch_panic(panic_aborts).unwrap());
        }
    }
}
