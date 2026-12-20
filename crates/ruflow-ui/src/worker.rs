//! Background work for the UI.
//!
//! egui redraws the whole UI from state every frame, so the UI thread must never
//! block on I/O. Every store call runs on a tiny pool of worker threads; a job
//! returns a closure that applies its result to the app state on the UI thread,
//! then wakes the UI with `request_repaint`. When nothing is happening, no frame
//! is drawn at all, so an idle window costs ~0% CPU.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub type Apply<S> = Box<dyn FnOnce(&mut S) + Send>;
type Job<S> = Box<dyn FnOnce() -> Apply<S> + Send>;

pub struct Worker<S> {
    jobs: Sender<Job<S>>,
    done: Receiver<Apply<S>>,
    pending: usize,
}

impl<S: 'static> Worker<S> {
    pub fn new(threads: usize, ctx: egui::Context) -> Self {
        let (jobs_tx, jobs_rx) = channel::<Job<S>>();
        let (done_tx, done_rx) = channel::<Apply<S>>();
        let jobs_rx = Arc::new(Mutex::new(jobs_rx));
        for i in 0..threads.max(1) {
            let rx = jobs_rx.clone();
            let tx = done_tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name(format!("ruflow-ui-{i}"))
                .stack_size(2 * 1024 * 1024)
                .spawn(move || loop {
                    let job = match rx.lock() {
                        Ok(r) => match r.recv() {
                            Ok(j) => j,
                            Err(_) => return,
                        },
                        Err(_) => return,
                    };
                    let apply = job();
                    if tx.send(apply).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                })
                .expect("spawn worker");
        }
        Worker {
            jobs: jobs_tx,
            done: done_rx,
            pending: 0,
        }
    }

    /// Run `f` off the UI thread; its returned closure is applied to the state later.
    pub fn spawn(&mut self, f: impl FnOnce() -> Apply<S> + Send + 'static) {
        self.pending += 1;
        let _ = self.jobs.send(Box::new(f));
    }

    /// Results that finished since the last frame.
    pub fn drain(&mut self) -> Vec<Apply<S>> {
        let out: Vec<_> = self.done.try_iter().collect();
        self.pending -= out.len().min(self.pending);
        out
    }

    pub fn busy(&self) -> bool {
        self.pending > 0
    }
}
