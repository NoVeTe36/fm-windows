use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_channel::Sender;
use fm_engine::ops::{
    Answer, Control, Failure, JobEvent, Jobs, OpError, Progress, Question, Reply, Request, Summary,
};
use gpui::{Context, EventEmitter, Task};

use crate::text::{self, Prompt};

/// How often progress is drawn at most.
const TICK: Duration = Duration::from_millis(100);

/// A job has ended, and what came of it.
#[derive(Clone, Debug)]
pub struct Ended {
    pub id: u64,
    pub summary: Arc<Summary>,
}

/// The person wants to see what went wrong in a job.
#[derive(Clone, Copy, Debug)]
pub struct ShowErrors(pub u64);

pub enum State {
    Running,
    Asking {
        /// Counts up, so the smallest was asked first.
        number: u64,
        question: Box<Question>,
        reply: Sender<Answer>,
    },
    Ended(Arc<Summary>),
    /// There was not even a thread for it.
    Broken,
}

pub struct Job {
    pub id: u64,
    pub request: Request,
    pub state: State,
    /// How far it was at the last look.
    pub progress: Progress,
    pub control: Arc<Control>,
    _listening: Task<()>,
}

impl Job {
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running | State::Asking { .. })
    }

    /// Whether nobody has to know how it went. A person sees new names in the list.
    pub fn is_quiet(&self) -> bool {
        matches!(
            self.request,
            Request::Rename { .. } | Request::NewFolder { .. }
        )
    }

    /// Whether the job can rest. Windows does not stop between two files on their way to the
    /// Recycle Bin.
    pub fn can_pause(&self) -> bool {
        !matches!(self.request, Request::Recycle { .. })
    }

    /// Whether there is something to read before it goes away.
    fn went_wrong(&self) -> bool {
        match &self.state {
            State::Running | State::Asking { .. } => false,
            State::Broken => true,
            State::Ended(summary) => {
                !summary.failed.is_empty()
                    || !summary.left_behind.is_empty()
                    || summary.erased > 0
                    || summary.lost_streams > 0
            }
        }
    }

    /// Everything that went wrong, to read.
    pub fn errors(&self) -> Option<Prompt> {
        match &self.state {
            State::Ended(summary) => Some(text::errors(summary)),
            _ => None,
        }
    }

    /// Whether nothing happened because the person did not want it after all.
    fn never_was(&self) -> bool {
        let is_deleting = matches!(
            self.request,
            Request::Recycle { .. } | Request::Erase { .. }
        );
        matches!(&self.state, State::Ended(summary)
            if summary.done == 0 && (summary.is_cancelled || is_deleting))
            && !self.went_wrong()
    }
}

/// The jobs of a window: those that run, and those whose outcome is still on show.
pub struct JobList {
    jobs: Jobs,
    /// Oldest first.
    list: Vec<Job>,
    next: u64,
    asked: u64,
    /// Looks at the progress, only while there is any.
    ticking: Option<Task<()>>,
}

impl EventEmitter<Ended> for JobList {}
impl EventEmitter<ShowErrors> for JobList {}

impl JobList {
    pub fn new(jobs: Jobs) -> Self {
        Self {
            jobs,
            list: Vec::new(),
            next: 0,
            asked: 0,
            ticking: None,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Job> {
        self.list.iter()
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.list.iter().find(|job| job.id == id)
    }

    pub fn running(&self) -> usize {
        self.list.iter().filter(|job| job.is_running()).count()
    }

    pub fn went_wrong(&self) -> bool {
        self.list.iter().any(Job::went_wrong)
    }

    /// Starts a job. Those that went well before make room for it.
    pub fn start(&mut self, request: Request, cx: &mut Context<Self>) -> u64 {
        self.list.retain(|job| job.is_running() || job.went_wrong());
        let id = self.next;
        self.next += 1;
        let (control, events) = self.jobs.start(request.clone());
        let listening = cx.spawn(async move |this, cx| {
            loop {
                let event = events.recv().await.ok();
                let is_over = !matches!(event, Some(JobEvent::Asks { .. }));
                let heard = this.update(cx, |this, cx| this.hear(id, event, cx));
                if is_over || heard.is_err() {
                    return;
                }
            }
        });
        self.list.push(Job {
            id,
            request,
            state: State::Running,
            progress: control.progress(),
            control,
            _listening: listening,
        });
        self.tick(cx);
        cx.notify();
        id
    }

    /// Starts to delete `items`, without those that a job already deletes in the same way: a
    /// second press can come before the list has changed.
    pub fn delete(
        &mut self,
        mut items: Vec<PathBuf>,
        request: fn(Vec<PathBuf>) -> Request,
        cx: &mut Context<Self>,
    ) {
        let kind = std::mem::discriminant(&request(Vec::new()));
        let mut on_the_way = HashSet::new();
        for job in self.list.iter().filter(|job| job.is_running()) {
            if let Request::Recycle { items } | Request::Erase { items } = &job.request
                && std::mem::discriminant(&job.request) == kind
            {
                on_the_way.extend(items);
            }
        }
        items.retain(|item| !on_the_way.contains(item));
        if !items.is_empty() {
            self.start(request(items), cx);
        }
    }

    fn hear(&mut self, id: u64, event: Option<JobEvent>, cx: &mut Context<Self>) {
        let Some(ix) = self.list.iter().position(|job| job.id == id) else {
            return;
        };
        let job = &mut self.list[ix];
        job.progress = job.control.progress();
        match event {
            Some(JobEvent::Asks { question, reply }) => {
                self.asked += 1;
                job.state = State::Asking {
                    number: self.asked,
                    question: Box::new(question),
                    reply,
                };
            }
            Some(JobEvent::Ended(summary)) => {
                let summary = Arc::new(summary);
                job.state = State::Ended(Arc::clone(&summary));
                if job.is_quiet() || job.never_was() {
                    self.list.remove(ix);
                }
                cx.emit(Ended { id, summary });
            }
            None if job.is_quiet() => {
                let item = match &job.request {
                    Request::Rename { item, .. } => item.clone(),
                    Request::NewFolder { parent, .. } => parent.clone(),
                    _ => PathBuf::new(),
                };
                let summary = Arc::new(Summary {
                    failed: vec![Failure {
                        item,
                        to: None,
                        error: OpError::Other { code: 0 },
                    }],
                    ..Summary::default()
                });
                self.list.remove(ix);
                cx.emit(Ended { id, summary });
            }
            None => job.state = State::Broken,
        }
        cx.notify();
    }

    /// The question that waits longest, and its number.
    pub fn question(&self) -> Option<(u64, &Question)> {
        let questions = self.list.iter().filter_map(|job| match &job.state {
            State::Asking {
                number, question, ..
            } => Some((*number, &**question)),
            _ => None,
        });
        questions.min_by_key(|(number, _)| *number)
    }

    pub fn answer(&mut self, wanted: u64, answer: Answer, cx: &mut Context<Self>) {
        for job in &mut self.list {
            if let State::Asking { number, reply, .. } = &job.state
                && *number == wanted
            {
                // Fails when the job was stopped meanwhile and wants no answer.
                let _ = reply.try_send(answer);
                job.state = State::Running;
            }
        }
        self.tick(cx);
        cx.notify();
    }

    pub fn set_paused(&mut self, id: u64, is_paused: bool, cx: &mut Context<Self>) {
        if let Some(job) = self.get(id) {
            if is_paused {
                job.control.pause();
            } else {
                job.control.resume();
            }
        }
        self.tick(cx);
        cx.notify();
    }

    pub fn stop(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.list.iter_mut().find(|job| job.id == id) {
            stop(job);
        }
        cx.notify();
    }

    pub fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.list
            .iter_mut()
            .filter(|job| job.is_running())
            .for_each(stop);
        cx.notify();
    }

    /// Takes the outcome of a job off the screen.
    pub fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.list.retain(|job| job.id != id || job.is_running());
        cx.notify();
    }

    /// Tries again what failed in a job, and only that.
    pub fn retry(&mut self, id: u64, cx: &mut Context<Self>) {
        let again = match self.get(id) {
            Some(Job {
                request,
                state: State::Ended(summary),
                ..
            }) => summary.again(request),
            Some(Job {
                request,
                state: State::Broken,
                ..
            }) => vec![request.clone()],
            _ => return,
        };
        self.dismiss(id, cx);
        for request in again {
            self.start(request, cx);
        }
    }

    /// Whether any job makes progress by itself.
    fn is_moving(&self) -> bool {
        self.list
            .iter()
            .any(|job| matches!(job.state, State::Running) && !job.control.is_paused())
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking.is_some() || !self.is_moving() {
            return;
        }
        self.ticking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let goes_on = this.update(cx, |this, cx| {
                    let mut is_changed = false;
                    for job in &mut this.list {
                        let now = job.control.progress();
                        is_changed |= now != job.progress;
                        job.progress = now;
                    }
                    if is_changed {
                        cx.notify();
                    }
                    let goes_on = this.is_moving();
                    if !goes_on {
                        this.ticking = None;
                    }
                    goes_on
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    #[cfg(test)]
    pub fn is_ticking(&self) -> bool {
        self.ticking.is_some()
    }
}

fn stop(job: &mut Job) {
    job.control.stop();
    if let State::Asking { reply, .. } = &job.state {
        let _ = reply.try_send(Answer {
            reply: Reply::Cancel,
            for_all: false,
        });
        job.state = State::Running;
    }
}
