//! Worker threads whose results come back in the order of the tasks.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Number of threads worth starting for computing.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

pub struct Pool<T, R> {
    tasks: Option<Sender<(T, SyncSender<R>)>>,
    results: VecDeque<Receiver<R>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static, R: Send + 'static> Pool<T, R> {
    pub fn new(threads: usize, work: impl Fn(T) -> R + Send + Sync + 'static) -> Pool<T, R> {
        let (tasks, rx) = channel::<(T, SyncSender<R>)>();
        let (rx, work) = (Arc::new(Mutex::new(rx)), Arc::new(work));
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..threads.max(1))
            .map(|_| {
                let (rx, work, stop) = (rx.clone(), work.clone(), stop.clone());
                std::thread::spawn(move || loop {
                    let task = rx.lock().unwrap().recv();
                    match task {
                        Ok((t, out)) if !stop.load(Ordering::Relaxed) => drop(out.send(work(t))),
                        _ => return,
                    }
                })
            })
            .collect();
        Pool { tasks: Some(tasks), results: VecDeque::new(), stop, threads }
    }

    /// Room for more tasks. The limit bounds the memory held by finished results.
    pub fn hungry(&self) -> bool {
        self.results.len() < self.threads.len() * 4
    }

    pub fn push(&mut self, t: T) {
        let (tx, rx) = sync_channel(1);
        self.results.push_back(rx);
        let _ = self.tasks.as_ref().unwrap().send((t, tx));
    }

    /// The result of the oldest task if it is there already.
    pub fn ready(&mut self) -> Option<R> {
        let r = self.results.front()?.try_recv().ok()?;
        self.results.pop_front();
        Some(r)
    }

    /// Waits for the oldest task. `None`: there is none.
    pub fn pop(&mut self) -> Option<R> {
        self.results.pop_front().map(|r| r.recv().expect("a worker thread has failed"))
    }
}

impl<T, R> Drop for Pool<T, R> {
    /// Tasks not yet started are dropped; the running ones are waited for.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tasks = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
