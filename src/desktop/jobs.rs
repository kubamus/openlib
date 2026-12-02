use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
};

use anyhow::{Context, Result};
use openlib::Backend;
use serde_json::Value;

type Task = Box<dyn FnOnce(&Backend) -> Result<Value> + Send>;
type Completion = Box<dyn FnOnce(Result<Value>)>;

pub struct Jobs {
    sender: RefCell<Option<Sender<(usize, Task)>>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    receiver: Receiver<(usize, Result<Value>)>,
    pending: RefCell<HashMap<usize, Completion>>,
    next: Cell<usize>,
}

impl Jobs {
    pub fn new(backend: Backend, name: &str) -> Result<Self> {
        let (sender, jobs) = mpsc::channel::<(usize, Task)>();
        let (results, receiver) = mpsc::channel();
        let worker = thread::Builder::new().name(name.into()).spawn(move || {
            for (id, task) in jobs {
                if results.send((id, task(&backend))).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            sender: RefCell::new(Some(sender)),
            worker: RefCell::new(Some(worker)),
            receiver,
            pending: RefCell::new(HashMap::new()),
            next: Cell::new(0),
        })
    }

    pub fn submit(
        &self,
        task: impl FnOnce(&Backend) -> Result<Value> + Send + 'static,
        completion: impl FnOnce(Result<Value>) + 'static,
    ) -> Result<()> {
        let id = self.next.get();
        self.next.set(id.wrapping_add(1));
        self.sender
            .borrow()
            .as_ref()
            .context("OpenLib is closing.")?
            .send((id, Box::new(task)))
            .map_err(|_| anyhow::anyhow!("The library worker stopped."))?;
        self.pending.borrow_mut().insert(id, Box::new(completion));
        Ok(())
    }

    pub fn poll(&self) {
        while let Ok((id, result)) = self.receiver.try_recv() {
            let completion = self.pending.borrow_mut().remove(&id);
            if let Some(completion) = completion {
                completion(result);
            }
        }
    }

    pub fn finish(&self) {
        self.sender.borrow_mut().take();
        if let Some(worker) = self.worker.borrow_mut().take() {
            if worker.join().is_err() {
                eprintln!("The OpenLib library worker stopped unexpectedly.");
            }
        }
        self.poll();
    }
}
