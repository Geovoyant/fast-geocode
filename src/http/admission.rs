use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use rayon::{ThreadPool, ThreadPoolBuilder};
use tokio::sync::oneshot;

use crate::{
    error::Result,
    http::problem::Problem,
    stop::{self, CancelOnDrop, Stop},
};

const RETRY_AFTER_SECONDS: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Interactive,
    Standard,
}

pub(crate) struct Lookups {
    pool: ThreadPool,
    queue: Arc<Queue>,
    queue_wait: Duration,
    work_timeout: Duration,
    sessions: Arc<Mutex<Sessions>>,
}

#[derive(Default)]
struct Sessions {
    latest: HashMap<String, Latest>,
    asked: u64,
}

struct Latest {
    asked: u64,
    cancel: Arc<AtomicBool>,
    superseded: oneshot::Sender<()>,
}

struct Turn {
    sessions: Arc<Mutex<Sessions>>,
    session: String,
    asked: u64,
    superseded: oneshot::Receiver<()>,
}

impl Turn {
    fn take(sessions: &Arc<Mutex<Sessions>>, session: String, cancel: Arc<AtomicBool>) -> Self {
        let (tell, superseded) = oneshot::channel();
        let mut held = sessions.lock().unwrap_or_else(PoisonError::into_inner);
        held.asked += 1;
        let asked = held.asked;
        let before = held.latest.insert(
            session.clone(),
            Latest {
                asked,
                cancel,
                superseded: tell,
            },
        );
        drop(held);
        if let Some(before) = before {
            let _ = before.superseded.send(());
            before.cancel.store(true, Ordering::Relaxed);
        }
        Self {
            sessions: Arc::clone(sessions),
            session,
            asked,
            superseded,
        }
    }

    fn superseded(&mut self) -> bool {
        self.superseded.try_recv().is_ok()
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut held = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if held
            .latest
            .get(&self.session)
            .is_some_and(|latest| latest.asked == self.asked)
        {
            held.latest.remove(&self.session);
        }
    }
}

struct Queue {
    lines: Mutex<Lines>,
    due: Condvar,
    running: AtomicUsize,
    workers: usize,
}

#[derive(Default)]
struct Lines {
    interactive: VecDeque<Waiting>,
    standard: VecDeque<Waiting>,
    reaper_until: Option<Instant>,
    drainers: usize,
    closed: bool,
}

struct Waiting {
    admit_by: Instant,
    ticket: Ticket,
}

struct Ticket {
    cancel: Arc<AtomicBool>,
    job: Box<dyn FnOnce(Admit) + Send>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admit {
    Run,
    Refuse,
}

enum Reply<T> {
    Ran(std::thread::Result<Result<T>>),
    Refused,
}

impl Lookups {
    pub(crate) fn new(
        workers: usize,
        queue_wait: Duration,
        work_timeout: Duration,
    ) -> std::io::Result<Self> {
        let workers = workers.max(1);
        let pool = ThreadPoolBuilder::new()
            .num_threads(workers)
            .thread_name(|index| format!("lookup-{index}"))
            .build()
            .map_err(std::io::Error::other)?;
        let queue = Arc::new(Queue {
            lines: Mutex::new(Lines::default()),
            due: Condvar::new(),
            running: AtomicUsize::new(0),
            workers,
        });
        let reaper = Arc::clone(&queue);
        std::thread::Builder::new()
            .name("lookup-reaper".to_string())
            .spawn(move || reap(&reaper))?;
        Ok(Self {
            pool,
            queue,
            queue_wait,
            work_timeout,
            sessions: Arc::default(),
        })
    }

    pub(crate) async fn run<T, F>(&self, class: Class, work: F) -> Result<T, Problem>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        self.run_latest(class, None, work).await
    }

    pub(crate) async fn run_latest<T, F>(
        &self,
        class: Class,
        session: Option<String>,
        work: F,
    ) -> Result<T, Problem>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let _cancel = CancelOnDrop(Arc::clone(&cancel));
        let mut turn =
            session.map(|session| Turn::take(&self.sessions, session, Arc::clone(&cancel)));
        let (send, mut receive) = oneshot::channel();
        let timeout = self.work_timeout;
        let flag = Arc::clone(&cancel);
        let job = Box::new(move |admit: Admit| {
            let reply = match admit {
                Admit::Run => {
                    let stop = Stop::new(timeout, flag);
                    Reply::Ran(catch_unwind(AssertUnwindSafe(|| stop::within(stop, work))))
                }
                Admit::Refuse => Reply::Refused,
            };
            let _ = send.send(reply);
        });
        let drain = self
            .queue
            .push(class, self.queue_wait, Ticket { cancel, job });
        if drain {
            let queue = Arc::clone(&self.queue);
            self.pool.spawn(move || queue.drain());
        }
        let reply = match &mut turn {
            Some(turn) => tokio::select! {
                biased;
                reply = &mut receive => reply,
                Ok(()) = &mut turn.superseded => return Err(Problem::superseded()),
            },
            None => receive.await,
        };
        match reply {
            Ok(Reply::Ran(Ok(Ok(answer)))) => Ok(answer),
            _ if turn.as_mut().is_some_and(Turn::superseded) => Err(Problem::superseded()),
            Ok(Reply::Ran(Ok(Err(error)))) => Err(Problem::from(error)),
            Ok(Reply::Ran(Err(payload))) => Err(Problem::panicked(payload.as_ref())),
            Ok(Reply::Refused) | Err(_) => Err(Problem::busy(RETRY_AFTER_SECONDS)),
        }
    }

    #[cfg(test)]
    fn sessions(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .latest
            .len()
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.queue.lock().len()
    }

    #[cfg(test)]
    fn drainers(&self) -> usize {
        self.queue.lock().drainers
    }
}

impl Drop for Lookups {
    fn drop(&mut self) {
        self.queue.lock().closed = true;
        self.queue.due.notify_all();
    }
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, class: Class, wait: Duration, ticket: Ticket) -> bool {
        let mut lines = self.lock();
        let waiting = Waiting {
            admit_by: Instant::now() + wait,
            ticket,
        };
        match class {
            Class::Interactive => lines.interactive.push_back(waiting),
            Class::Standard => lines.standard.push_back(waiting),
        }
        let drain = lines.drainers < self.workers;
        if drain {
            lines.drainers += 1;
        }
        let wake_reaper = self.reaper_late(&lines);
        drop(lines);
        if wake_reaper {
            self.due.notify_one();
        }
        drain
    }

    fn reaper_late(&self, lines: &Lines) -> bool {
        let idle = self
            .workers
            .saturating_sub(self.running.load(Ordering::Acquire));
        lines.len() > idle
            && lines
                .earliest()
                .is_some_and(|earliest| lines.reaper_until.is_none_or(|until| earliest < until))
    }

    fn drain(&self) {
        loop {
            let mut lines = self.lock();
            let Some(Waiting { admit_by, ticket }) = lines
                .interactive
                .pop_front()
                .or_else(|| lines.standard.pop_front())
            else {
                lines.drainers -= 1;
                return;
            };
            self.running.fetch_add(1, Ordering::AcqRel);
            let wake_reaper = self.reaper_late(&lines);
            drop(lines);
            if wake_reaper {
                self.due.notify_one();
            }
            if Instant::now() > admit_by {
                ticket.settle(Admit::Refuse);
            } else {
                ticket.settle(Admit::Run);
            }
            self.running.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Lines {
    fn len(&self) -> usize {
        self.interactive.len() + self.standard.len()
    }

    fn take_due(&mut self, now: Instant) -> Vec<Ticket> {
        let mut due = Vec::new();
        for line in [&mut self.interactive, &mut self.standard] {
            while line.front().is_some_and(|waiting| waiting.admit_by <= now) {
                if let Some(waiting) = line.pop_front() {
                    due.push(waiting.ticket);
                }
            }
        }
        due
    }

    fn earliest(&self) -> Option<Instant> {
        [self.interactive.front(), self.standard.front()]
            .into_iter()
            .flatten()
            .map(|waiting| waiting.admit_by)
            .min()
    }
}

impl Ticket {
    fn settle(self, admit: Admit) {
        if !self.cancel.load(Ordering::Relaxed) {
            (self.job)(admit);
        }
    }
}

fn reap(queue: &Queue) {
    let mut lines = queue.lock();
    loop {
        if lines.closed {
            return;
        }
        let now = Instant::now();
        let due = lines.take_due(now);
        if !due.is_empty() {
            lines.reaper_until = Some(now);
            drop(lines);
            for ticket in due {
                ticket.settle(Admit::Refuse);
            }
            lines = queue.lock();
            continue;
        }
        lines.reaper_until = lines.earliest();
        lines = match lines.reaper_until {
            Some(until) => {
                queue
                    .due
                    .wait_timeout(lines, until.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => queue
                .due
                .wait(lines)
                .unwrap_or_else(PoisonError::into_inner),
        };
        lines.reaper_until = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Weak, mpsc};

    use super::*;
    use crate::http::problem::ErrorCode;

    const PATIENT: Duration = Duration::from_secs(10);

    fn lookups(queue_wait: Duration, work_timeout: Duration) -> Arc<Lookups> {
        Arc::new(Lookups::new(1, queue_wait, work_timeout).expect("spawn workers"))
    }

    async fn hold(lookups: &Arc<Lookups>) -> (mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
        let (release, gate) = mpsc::channel::<()>();
        let (started, start) = oneshot::channel();
        let held = Arc::clone(lookups);
        let task = tokio::spawn(async move {
            held.run(Class::Standard, move || {
                let _ = started.send(());
                let _ = gate.recv();
                Ok(())
            })
            .await
            .expect("the held lookup answers");
        });
        start.await.expect("the worker took the held lookup");
        (release, task)
    }

    async fn queued(lookups: &Lookups, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while lookups.waiting() < count {
            assert!(Instant::now() < deadline, "{count} lookups never queued");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn submit(
        lookups: &Arc<Lookups>,
        class: Class,
        name: &'static str,
        order: &Arc<Mutex<Vec<&'static str>>>,
    ) -> tokio::task::JoinHandle<Result<(), Problem>> {
        let lookups = Arc::clone(lookups);
        let order = Arc::clone(order);
        tokio::spawn(async move {
            lookups
                .run(class, move || {
                    order.lock().expect("order").push(name);
                    Ok(())
                })
                .await
        })
    }

    async fn probe(lookups: &Lookups) {
        let answered = tokio::time::timeout(
            Duration::from_secs(2),
            lookups.run(Class::Standard, || Ok(7)),
        )
        .await
        .expect("the probe is answered in time");
        assert_eq!(answered.ok(), Some(7));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_free_worker_takes_interactive_lookups_before_standard_ones() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let (release, held) = hold(&lookups).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for (count, (class, name)) in [
            (Class::Standard, "s1"),
            (Class::Interactive, "i1"),
            (Class::Interactive, "i2"),
        ]
        .into_iter()
        .enumerate()
        {
            tasks.push(submit(&lookups, class, name, &order));
            queued(&lookups, count + 1).await;
        }
        release.send(()).expect("release");
        held.await.expect("held");
        for task in tasks {
            assert!(task.await.expect("joined").is_ok());
        }
        assert_eq!(*order.lock().expect("order"), ["i1", "i2", "s1"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_lookups_schedule_no_more_drainers_than_workers() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let (release, held) = hold(&lookups).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let tasks = (0..20)
            .map(|_| submit(&lookups, Class::Interactive, "i", &order))
            .collect::<Vec<_>>();
        queued(&lookups, 20).await;
        assert_eq!(lookups.drainers(), 1);
        release.send(()).expect("release");
        held.await.expect("held");
        for task in tasks {
            assert!(task.await.expect("joined").is_ok());
        }
        assert_eq!(order.lock().expect("order").len(), 20);
        let deadline = Instant::now() + Duration::from_secs(5);
        while lookups.drainers() > 0 {
            assert!(Instant::now() < deadline, "a drainer never stopped");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        probe(&lookups).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lookup_no_worker_takes_in_time_is_refused_busy_before_it_runs() {
        let wait = Duration::from_millis(20);
        let lookups = lookups(wait, Duration::from_secs(10));
        let (release, held) = hold(&lookups).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        for class in [Class::Interactive, Class::Standard] {
            let started = Instant::now();
            let problem = submit(&lookups, class, "waiting", &order)
                .await
                .expect("joined")
                .expect_err("no worker took the lookup in time");
            let waited = started.elapsed();
            assert_eq!(problem.status(), 503);
            assert_eq!(problem.error_code(), ErrorCode::Busy);
            assert_eq!(problem.retry_after(), Some(1));
            assert!(waited >= wait, "{waited:?}");
            assert!(waited < wait + Duration::from_secs(2), "{waited:?}");
        }
        release.send(()).expect("release");
        held.await.expect("held");
        probe(&lookups).await;
        assert!(order.lock().expect("order").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_lookup_whose_client_left_never_runs() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let (release, held) = hold(&lookups).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let left = submit(&lookups, Class::Interactive, "left", &order);
        queued(&lookups, 1).await;
        left.abort();
        assert!(left.await.expect_err("aborted").is_cancelled());
        release.send(()).expect("release");
        held.await.expect("held");
        probe(&lookups).await;
        assert!(order.lock().expect("order").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_lookup_whose_client_left_stops_at_its_next_check() {
        let lookups = lookups(PATIENT, Duration::from_secs(60));
        let (started, start) = oneshot::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stopped);
        let running = Arc::clone(&lookups);
        let task = tokio::spawn(async move {
            running
                .run(Class::Standard, move || {
                    let _ = started.send(());
                    let until = Instant::now() + Duration::from_secs(30);
                    let checked = loop {
                        if let Err(error) = stop::check() {
                            break Err(error);
                        }
                        if Instant::now() > until {
                            break Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    };
                    flag.store(true, Ordering::Relaxed);
                    checked
                })
                .await
        });
        start.await.expect("the lookup started");
        task.abort();
        assert!(task.await.expect_err("aborted").is_cancelled());
        probe(&lookups).await;
        assert!(stopped.load(Ordering::Relaxed));
    }

    fn typed(
        lookups: &Arc<Lookups>,
        session: &str,
        name: &'static str,
        order: &Arc<Mutex<Vec<&'static str>>>,
    ) -> tokio::task::JoinHandle<Result<(), Problem>> {
        let lookups = Arc::clone(lookups);
        let order = Arc::clone(order);
        let session = Some(session.to_string());
        tokio::spawn(async move {
            lookups
                .run_latest(Class::Interactive, session, move || {
                    order.lock().expect("order").push(name);
                    Ok(())
                })
                .await
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_lookup_is_superseded_by_the_next_of_its_session_and_never_runs() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let (release, held) = hold(&lookups).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let first = typed(&lookups, "a", "a1", &order);
        queued(&lookups, 1).await;
        let other = typed(&lookups, "b", "b1", &order);
        queued(&lookups, 2).await;
        let plain = submit(&lookups, Class::Interactive, "plain", &order);
        queued(&lookups, 3).await;
        let second = typed(&lookups, "a", "a2", &order);
        let problem = tokio::time::timeout(Duration::from_secs(2), first)
            .await
            .expect("the superseded lookup answers while the worker is held")
            .expect("joined")
            .expect_err("a newer lookup of the session arrived");
        assert_eq!(problem.status(), 409);
        assert_eq!(problem.error_code(), ErrorCode::Superseded);
        assert_eq!(problem.retry_after(), None);
        release.send(()).expect("release");
        held.await.expect("held");
        for task in [other, plain, second] {
            assert!(task.await.expect("joined").is_ok());
        }
        assert_eq!(*order.lock().expect("order"), ["b1", "plain", "a2"]);
        assert_eq!(lookups.sessions(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_lookup_is_superseded_and_stops_at_its_next_check() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let (started, start) = oneshot::channel();
        let (stopped, stop) = mpsc::channel();
        let running = Arc::clone(&lookups);
        let first = tokio::spawn(async move {
            running
                .run_latest(Class::Interactive, Some("a".to_string()), move || {
                    let _ = started.send(());
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < deadline {
                        if let Err(error) = stop::check() {
                            let _ = stopped.send(());
                            return Err(error);
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Ok(())
                })
                .await
        });
        start.await.expect("the worker took the first lookup");
        let order = Arc::new(Mutex::new(Vec::new()));
        let second = typed(&lookups, "a", "a2", &order);
        let problem = first
            .await
            .expect("joined")
            .expect_err("a newer lookup of the session arrived");
        assert_eq!(problem.error_code(), ErrorCode::Superseded);
        stop.recv_timeout(Duration::from_secs(2))
            .expect("the superseded work stopped at its check");
        assert!(second.await.expect("joined").is_ok());
        assert_eq!(*order.lock().expect("order"), ["a2"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lookup_that_answered_is_not_superseded_by_a_later_one() {
        let lookups = lookups(PATIENT, Duration::from_secs(10));
        let order = Arc::new(Mutex::new(Vec::new()));
        for name in ["a1", "a2", "a3"] {
            assert!(
                typed(&lookups, "a", name, &order)
                    .await
                    .expect("joined")
                    .is_ok()
            );
        }
        assert_eq!(*order.lock().expect("order"), ["a1", "a2", "a3"]);
        assert_eq!(lookups.sessions(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_work_deadline_starts_when_a_worker_takes_the_lookup() {
        let work = Duration::from_millis(500);
        let lookups = lookups(PATIENT, work);
        let (release, held) = hold(&lookups).await;
        let started = Instant::now();
        let waiting = Arc::clone(&lookups);
        let waiting = tokio::spawn(async move {
            waiting
                .run(Class::Interactive, || {
                    std::thread::sleep(Duration::from_millis(20));
                    stop::check()?;
                    Ok("answered")
                })
                .await
        });
        queued(&lookups, 1).await;
        tokio::time::sleep(2 * work).await;
        release.send(()).expect("release");
        held.await.expect("held");
        assert_eq!(waiting.await.expect("joined").ok(), Some("answered"));
        assert!(started.elapsed() > work);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lookup_past_its_work_deadline_answers_timeout() {
        let lookups = lookups(PATIENT, Duration::from_millis(5));
        let problem = lookups
            .run(Class::Standard, || -> Result<()> {
                std::thread::sleep(Duration::from_millis(20));
                stop::check()
            })
            .await
            .expect_err("the lookup ran past its deadline");
        assert_eq!(problem.status(), 503);
        assert_eq!(problem.error_code(), ErrorCode::Timeout);
        assert_eq!(problem.retry_after(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_the_lookups_stops_their_workers() {
        let lookups = Lookups::new(2, PATIENT, Duration::from_secs(10)).expect("spawn workers");
        probe(&lookups).await;
        let queue: Weak<Queue> = Arc::downgrade(&lookups.queue);
        drop(lookups);
        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.upgrade().is_some() {
            assert!(Instant::now() < deadline, "the workers kept running");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
