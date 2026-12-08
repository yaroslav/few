//! Work beside the viewer on a thread of its own that waits for something to
//! do and is woken when it is no longer wanted.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use few_doc::Background;

/// A queue a worker waits on, woken when told to look again.
#[derive(Default)]
struct Queue {
    jobs: Mutex<Vec<u32>>,
    more: Condvar,
}

#[test]
fn a_worker_waiting_for_work_ends_as_soon_as_its_handle_drops() {
    let queue = Arc::new(Queue::default());
    let (done_tx, done) = mpsc::channel();
    let worker = {
        let queue = Arc::clone(&queue);
        Background::spawn_with_stack("few-wait", 1 << 20, move |stop| {
            let mut jobs = queue.jobs.lock().unwrap();
            loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(job) = jobs.pop() {
                    let _ = done_tx.send(job);
                    continue;
                }
                // Waits with no time limit: only a job or the waker brings it
                // back.
                jobs = queue.more.wait(jobs).unwrap();
            }
        })
        .unwrap()
    };
    let worker = {
        let queue = Arc::clone(&queue);
        worker.waking(move || {
            let _jobs = queue.jobs.lock().unwrap();
            queue.more.notify_all();
        })
    };
    queue.jobs.lock().unwrap().push(7);
    queue.more.notify_all();
    assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(7));

    // Now it waits for more; dropping the handle wakes it, and it ends.
    std::thread::sleep(Duration::from_millis(50));
    let dropping = Instant::now();
    drop(worker);
    assert!(
        dropping.elapsed() < Duration::from_secs(5),
        "the drop waited {:?}",
        dropping.elapsed()
    );
    assert!(worker_ended(&done));
}

/// Whether the worker's end of the channel is gone.
fn worker_ended(done: &mpsc::Receiver<u32>) -> bool {
    matches!(done.try_recv(), Err(mpsc::TryRecvError::Disconnected))
}
