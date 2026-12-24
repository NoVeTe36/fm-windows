use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use async_channel::{Receiver, Sender};
use futures_lite::future;

use super::ask::{Answer, Ask, Question, Reply};
use super::control::Control;
use super::disk::{Disk, RecycleBin};
use super::run::{Request, Summary, run};
use crate::volume::Volume;

/// What a job tells the window.
#[derive(Debug)]
pub enum JobEvent {
    /// The job waits for the answer. Dropping `reply` unanswered means
    /// [`Reply::Cancel`].
    Asks {
        question: Question,
        reply: Sender<Answer>,
    },
    /// Nothing comes after this.
    Ended(Summary),
}

/// Runs jobs on threads of their own. Jobs that share a drive take turns, in the order in
/// which they were started; others run at the same time.
///
/// A clone starts jobs in the same line.
#[derive(Clone)]
pub struct Jobs {
    disk: Arc<dyn Disk>,
    bin: Arc<dyn RecycleBin>,
    line: Arc<Line>,
}

impl Jobs {
    pub fn new(disk: Arc<dyn Disk>, bin: Arc<dyn RecycleBin>) -> Self {
        Self {
            disk,
            bin,
            line: Arc::default(),
        }
    }

    /// Starts a job and returns at once. The channel closes without [`JobEvent::Ended`] only
    /// if no thread could be had for the job.
    pub fn start(&self, request: Request) -> (Arc<Control>, Receiver<JobEvent>) {
        let (events, heard) = async_channel::unbounded();
        let control = Arc::new(Control::default());
        // A new name is done in no time, so it does not wait for a long copy.
        let is_quick = matches!(request, Request::Rename { .. } | Request::NewFolder { .. });
        let place = (!is_quick).then(|| Place::take(&self.line, &request));
        let job = Job {
            request,
            disk: Arc::clone(&self.disk),
            bin: Arc::clone(&self.bin),
            control: Arc::clone(&control),
            events,
            place,
        };
        // A failed spawn drops the job, which closes the channel.
        let _ = thread::Builder::new()
            .name("change files".to_owned())
            .spawn(move || job.run());
        (control, heard)
    }
}

struct Job {
    request: Request,
    disk: Arc<dyn Disk>,
    bin: Arc<dyn RecycleBin>,
    control: Arc<Control>,
    events: Sender<JobEvent>,
    place: Option<Place>,
}

impl Job {
    fn run(self) {
        if let Some(place) = &self.place {
            place.add_numbers(&*self.disk, &self.request);
            self.control.set_waiting(true);
            place.wait(&self.control);
            self.control.set_waiting(false);
        }
        let ask = Messenger {
            events: self.events.clone(),
            control: Arc::clone(&self.control),
        };
        let summary = run(&self.request, &*self.disk, &*self.bin, &ask, &self.control);
        drop(self.place);
        // Fails when the window is gone, and then nobody wants to know.
        let _ = self.events.try_send(JobEvent::Ended(summary));
    }
}

/// Carries questions to the window.
struct Messenger {
    events: Sender<JobEvent>,
    control: Arc<Control>,
}

impl Ask for Messenger {
    fn ask(&self, question: Question) -> Answer {
        let (reply, answer) = async_channel::bounded(1);
        let closed = answer.clone();
        self.control.stop.on_stop(Box::new(move || {
            closed.close();
        }));
        let sent = self.events.try_send(JobEvent::Asks { question, reply });
        // A window that is gone leaves the question lying in the channel for ever.
        let gone = async {
            self.events.closed().await;
            None
        };
        let answer = sent
            .ok()
            .and_then(|()| future::block_on(future::or(async { answer.recv().await.ok() }, gone)));
        answer.unwrap_or(Answer {
            reply: Reply::Cancel,
            for_all: false,
        })
    }
}

/// The jobs that run or wait, oldest first.
#[derive(Default)]
struct Line {
    started: AtomicU64,
    tickets: Mutex<Vec<Ticket>>,
    changed: Condvar,
}

struct Ticket {
    /// Tells it from the others.
    number: u64,
    drives: HashSet<Drive>,
    is_stopped: bool,
}

/// A drive as far as it is known. The number is found only by asking the drive, but tells
/// when two letters mean the same.
#[derive(PartialEq, Eq, Hash)]
enum Drive {
    Named(Volume),
    Numbered(u64),
}

impl Line {
    fn tickets(&self) -> MutexGuard<'_, Vec<Ticket>> {
        self.tickets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, number: u64, change: impl FnOnce(&mut Ticket)) {
        let mut tickets = self.tickets();
        if let Some(ticket) = tickets.iter_mut().find(|ticket| ticket.number == number) {
            change(ticket);
        }
        drop(tickets);
        self.changed.notify_all();
    }
}

/// A place in the line, given back when dropped.
struct Place {
    line: Arc<Line>,
    number: u64,
}

impl Place {
    fn take(line: &Arc<Line>, request: &Request) -> Self {
        let mut tickets = line.tickets();
        let number = line.started.fetch_add(1, Ordering::Relaxed);
        let named = folders(request).map(Volume::of_path).map(Drive::Named);
        tickets.push(Ticket {
            number,
            drives: named.collect(),
            is_stopped: false,
        });
        Self {
            line: Arc::clone(line),
            number,
        }
    }

    fn add_numbers(&self, disk: &dyn Disk, request: &Request) {
        let folders: HashSet<_> = folders(request).collect();
        // A drive that does not answer is still known by its letter.
        let volumes = folders.iter().filter_map(|folder| disk.volume(folder).ok());
        let drives: Vec<_> = volumes.map(|volume| Drive::Numbered(volume.id)).collect();
        self.line
            .change(self.number, |ticket| ticket.drives.extend(drives));
    }

    /// Waits until no older job uses one of the drives, or until the job is stopped.
    fn wait(&self, control: &Control) {
        let (line, number) = (Arc::clone(&self.line), self.number);
        control.stop.on_stop(Box::new(move || {
            line.change(number, |ticket| ticket.is_stopped = true);
        }));
        let is_held = |tickets: &mut Vec<Ticket>| {
            let Some(at) = tickets.iter().position(|ticket| ticket.number == number) else {
                return false;
            };
            let (older, mine) = (&tickets[..at], &tickets[at]);
            let is_in_use = |other: &Ticket| !other.drives.is_disjoint(&mine.drives);
            !mine.is_stopped && older.iter().any(is_in_use)
        };
        let tickets = self.line.tickets();
        let held = self.line.changed.wait_while(tickets, is_held);
        drop(held.unwrap_or_else(PoisonError::into_inner));
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.line
            .tickets()
            .retain(|ticket| ticket.number != self.number);
        self.line.changed.notify_all();
    }
}

/// The folders whose drives a job uses.
fn folders(request: &Request) -> impl Iterator<Item = &Path> {
    let (items, to) = match request {
        Request::Copy { items, to } | Request::Move { items, to } => (&items[..], Some(&**to)),
        Request::Recycle { items } | Request::Erase { items } => (&items[..], None),
        Request::Rename { item, .. } => (std::slice::from_ref(item), None),
        Request::NewFolder { parent, .. } => (&[][..], Some(&**parent)),
    };
    let parents = items.iter().filter_map(|item| item.parent());
    parents.chain(to)
}
