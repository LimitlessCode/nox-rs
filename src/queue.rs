//! Send-tray queue. Owner: w2.
//!
//! All device work runs on ONE worker thread, drained from a job channel, so a
//! user switch or two adb pushes can never interleave. add()/share() only push a
//! job onto the channel, so the UI thread never blocks. Worker messages carry a
//! stable job id (not a vector index), so removing or clearing rows while a job
//! is in flight can never touch the wrong row.
use crate::transfer::{self, Cfg};
use crate::types::{Item, ItemState, Msg};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

enum Job {
    Push {
        id: u64,
        cfg: Arc<Cfg>,
        path: String,
        share_after: bool,
        reply: Sender<Msg>,
    },
    Share {
        id: u64,
        cfg: Arc<Cfg>,
        uri: String,
        reply: Sender<Msg>,
    },
}

fn is_transient(e: &str) -> bool {
    let e = e.to_lowercase();
    [
        "offline",
        "unauthorized",
        "device not found",
        "no devices",
        "emulators found",
        "connection reset",
        "connection refused",
        "closed",
        "busy",
        "timeout",
        "didn't respond",
        "cannot connect",
        "protocol fault",
    ]
    .iter()
    .any(|p| e.contains(p))
}

/// Run a device call, retrying it once if adb looks transiently unhappy.
fn retry_once<T, F: Fn() -> Result<T, String>>(f: F) -> Result<T, String> {
    match f() {
        Ok(v) => Ok(v),
        Err(e) if is_transient(&e) => {
            std::thread::sleep(Duration::from_millis(500));
            f()
        }
        Err(e) => Err(e),
    }
}

fn worker(rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        match job {
            Job::Push {
                id,
                cfg,
                path,
                share_after,
                reply,
            } => {
                let _ = reply.send(Msg::Sending(id as usize));
                match retry_once(|| transfer::push(&cfg, &path)) {
                    Ok(uri) => {
                        let _ = reply.send(Msg::Indexed(id as usize, uri.clone()));
                        if share_after {
                            match retry_once(|| transfer::share_uri(&cfg, &uri)) {
                                Ok(()) => {
                                    let _ = reply.send(Msg::Done(id as usize, "shared".into()));
                                }
                                Err(e) => {
                                    let _ = reply.send(Msg::Failed(id as usize, e));
                                }
                            }
                        } else {
                            let _ = reply.send(Msg::Done(id as usize, "pushed".into()));
                        }
                    }
                    Err(e) => {
                        let _ = reply.send(Msg::Failed(id as usize, e));
                    }
                }
                let _ = reply.send(Msg::Log(format!("push {path} done")));
            }
            Job::Share {
                id,
                cfg,
                uri,
                reply,
            } => match retry_once(|| transfer::share_uri(&cfg, &uri)) {
                Ok(()) => {
                    let _ = reply.send(Msg::Done(id as usize, "shared".into()));
                }
                Err(e) => {
                    let _ = reply.send(Msg::Failed(id as usize, e));
                }
            },
        }
    }
}

pub struct Queue {
    pub items: Vec<Item>,
    pub tx: Sender<Msg>,
    pub rx: Receiver<Msg>,
    /// share every successfully pushed file straight after it is indexed
    pub share_after: bool,
    job_tx: Sender<Job>,
    /// stable job id for each row in `items`, index-aligned with it
    job_ids: Vec<u64>,
    next_id: u64,
}

impl Default for Queue {
    fn default() -> Self {
        Queue::new()
    }
}

impl Queue {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (job_tx, job_rx) = channel();
        std::thread::spawn(move || worker(job_rx));
        Queue {
            items: Vec::new(),
            tx,
            rx,
            share_after: false,
            job_tx,
            job_ids: Vec::new(),
            next_id: 1,
        }
    }

    pub fn sender(&self) -> Sender<Msg> {
        self.tx.clone()
    }

    /// Queue local files. The UI thread only enqueues jobs here; the single
    /// worker thread pushes them one at a time.
    pub fn add(&mut self, cfg: Arc<Cfg>, paths: &[String], share_after: bool) -> usize {
        let mut n = 0;
        for p in paths {
            self.items.push(Item::new(p));
            let id = self.next_id;
            self.next_id += 1;
            self.job_ids.push(id);
            let job = Job::Push {
                id,
                cfg: cfg.clone(),
                path: p.clone(),
                share_after,
                reply: self.tx.clone(),
            };
            let _ = self.job_tx.send(job);
            n += 1;
        }
        n
    }

    /// Share an already indexed row (the tray's instagram button). Serialised
    /// behind any push that is already running.
    pub fn share(&mut self, cfg: Arc<Cfg>, idx: usize, tx: Sender<Msg>) {
        let (Some(it), Some(&id)) = (self.items.get(idx), self.job_ids.get(idx)) else {
            return;
        };
        let Some(uri) = it.uri.clone() else {
            let _ = tx.send(Msg::Failed(id as usize, "not indexed yet".into()));
            return;
        };
        let _ = self.job_tx.send(Job::Share {
            id,
            cfg,
            uri,
            reply: tx,
        });
    }

    pub fn remove(&mut self, idx: usize) {
        if idx < self.items.len() {
            self.items.remove(idx);
            if idx < self.job_ids.len() {
                self.job_ids.remove(idx);
            }
        }
    }

    pub fn clear_done(&mut self) {
        let mut i = 0;
        while i < self.items.len() {
            if matches!(self.items[i].state, ItemState::Sent | ItemState::Failed) {
                self.items.remove(i);
                if i < self.job_ids.len() {
                    self.job_ids.remove(i);
                }
            } else {
                i += 1;
            }
        }
    }

    fn index_of(&self, id: usize) -> Option<usize> {
        self.job_ids.iter().position(|&j| j == id as u64)
    }

    /// Drain worker messages. Returns true when anything changed (redraw). Any
    /// message for a row that is already gone is simply dropped.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(m) => {
                    changed = true;
                    match m {
                        Msg::Sending(id) => {
                            if let Some(i) = self.index_of(id) {
                                self.items[i].state = ItemState::Sending;
                            }
                        }
                        Msg::Indexed(id, uri) => {
                            if let Some(i) = self.index_of(id) {
                                self.items[i].uri = Some(uri);
                            }
                        }
                        Msg::Done(id, note) => {
                            if let Some(i) = self.index_of(id) {
                                self.items[i].state = ItemState::Sent;
                                self.items[i].note = note;
                            }
                        }
                        Msg::Failed(id, e) => {
                            if let Some(i) = self.index_of(id) {
                                self.items[i].state = ItemState::Failed;
                                self.items[i].note = e;
                            }
                        }
                        Msg::Queued(_) | Msg::Log(_) => {}
                    }
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        changed
    }

    pub fn sending(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.state, ItemState::Sending))
            .count()
    }

    pub fn pending(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.state, ItemState::Queued | ItemState::Sending))
            .count()
    }
}
