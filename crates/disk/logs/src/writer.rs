//! The thread that writes what calls hand it.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::block::Filling;
use crate::files::{self, Shelves, owners};
use crate::gauge::Gauge;
use crate::query::{self, Found, Query};
use crate::tail::{self, Later, Position};
use crate::{Entry, Limits, Moment, Owner, Place};

/// How long an entry waits for others to be written with.
const PATIENCE: Duration = Duration::from_secs(1);
/// How often files are looked over while nothing is logged.
const IDLE: Duration = Duration::from_secs(60);
/// The most bytes that may wait to be written.
const MOST_WAITING: u64 = 16 << 20;

/// What the thread is to do.
enum Job {
    /// Keep the entry.
    Keep(Arc<Owner>, Box<Entry>),
    /// Write what it holds, then answer.
    Flush(SyncSender<()>),
    /// Remove what there is of an app, then answer.
    Forget(Owner, SyncSender<io::Result<()>>),
    /// Remove the oldest files until so many bytes are free, then answer.
    Shed(u64, SyncSender<io::Result<u64>>),
    /// Write what it holds, and end.
    Stop,
}

/// What an app's logs go through, by app.
type Gauges = Mutex<BTreeMap<Arc<Owner>, Arc<Gauge>>>;

/// What the threads that log share with the one that writes.
#[derive(Debug)]
struct Shared {
    gauges: Gauges,
    /// The bytes handed over and not yet taken in.
    waiting: AtomicU64,
    /// Why something could not be written last.
    trouble: Mutex<Option<String>>,
    began: Instant,
}

/// The logs of a node. Dropped, it writes what it holds first.
#[derive(Debug)]
pub struct Logs {
    dir: PathBuf,
    limits: Limits,
    jobs: Sender<Job>,
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
}

impl Logs {
    /// The logs in `dir`, of which no more is kept than `limits` let.
    ///
    /// # Errors
    ///
    /// When `dir` cannot be read, or no thread be started.
    pub fn open(dir: impl Into<PathBuf>, limits: Limits) -> io::Result<Self> {
        let dir = dir.into();
        let shelves = Shelves::open(dir.clone(), limits)?;
        let shared = Arc::new(Shared {
            gauges: Mutex::default(),
            waiting: AtomicU64::new(0),
            trouble: Mutex::default(),
            began: Instant::now(),
        });
        let (jobs, given) = channel();
        let writer = Writer {
            shelves,
            shared: Arc::clone(&shared),
            filling: BTreeMap::new(),
        };
        let writer = thread::Builder::new()
            .name("logs".to_owned())
            .spawn(move || writer.run(&given))?;
        Ok(Self {
            dir,
            limits,
            jobs,
            shared,
            writer: Some(writer),
        })
    }

    /// Where the calls of `owner` are logged.
    #[must_use]
    pub fn of(&self, owner: Owner) -> Keeping {
        let owner = Arc::new(owner);
        let gauge = self.gauge(&owner);
        Keeping {
            owner,
            gauge,
            jobs: self.jobs.clone(),
            shared: Arc::clone(&self.shared),
        }
    }

    /// How much `owner` logs, which the apps of an area count together.
    fn gauge(&self, owner: &Arc<Owner>) -> Arc<Gauge> {
        let mut gauges = self.shared.gauges.lock();
        if let Some(gauge) = gauges.get(owner) {
            return Arc::clone(gauge);
        }
        let place = owner.place();
        let mut others = gauges.iter();
        let beside = match place {
            None | Some(Place::Space(_)) => None,
            Some(Place::Area { .. }) => others.find(|(other, _)| other.place() == place),
        };
        let limits = place.map_or(self.limits, |place| self.limits.of(place));
        let new = beside.map_or_else(|| Gauge::new(limits.second()), |(_, gauge)| gauge.beside());
        let gauge = Arc::new(new);
        let _none = gauges.insert(Arc::clone(owner), Arc::clone(&gauge));
        drop(gauges);
        gauge
    }

    /// What `query` asks for of the logs of `owner`, those of calls that just
    /// ended too. It reads files, and so may take a while.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn find(&self, owner: &Owner, query: &Query) -> io::Result<Found> {
        self.find_while(owner, query, || Ok(()))
    }

    /// The same, for as long as `asked`, which is called now and then, does not
    /// fail.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, and as `asked` does.
    pub fn find_while(
        &self,
        owner: &Owner,
        query: &Query,
        asked: impl Fn() -> io::Result<()>,
    ) -> io::Result<Found> {
        self.flush();
        query::find(&self.dir, owner, query, asked)
    }

    /// Has what calls that ended handed over written.
    fn flush(&self) {
        let (done, written) = sync_channel(1);
        if self.jobs.send(Job::Flush(done)).is_ok() {
            // It ended, if it does not answer: what is written is there.
            let _answered = written.recv();
        }
    }

    /// What was written of the logs of `owner` after `position`, about `bytes` of
    /// it at most. Whoever goes on from where it ends reads each call once, in
    /// the order in which they were written, within a second or so of its end.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn after(&self, owner: &Owner, position: Position, bytes: u64) -> io::Result<Later> {
        tail::after(&owner.folder(&self.dir), position, bytes)
    }

    /// The apps that there is something of, in order, those too whose first
    /// call just ended.
    ///
    /// # Errors
    ///
    /// When a directory cannot be read.
    pub fn owners(&self) -> io::Result<Vec<Owner>> {
        self.flush();
        let mut owners = owners(&self.dir)?;
        owners.sort();
        Ok(owners)
    }

    /// What was said last of [whose](Logs::own) `place` is, if there still are
    /// logs of it.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn whose(&self, place: &Place) -> io::Result<Option<Vec<u8>>> {
        files::whose(&self.dir, place)
    }

    /// Keeps `whose` place `place` is beside its logs, for as long as there are
    /// any: a node that holds no more of a space knows whose it was by that.
    ///
    /// # Errors
    ///
    /// When there are no logs of it, or this cannot be written.
    pub fn own(&self, place: &Place, whose: &[u8]) -> io::Result<()> {
        files::own(&self.dir, place, whose)
    }

    /// Removes what there is of `owner`.
    ///
    /// # Errors
    ///
    /// When a file cannot be removed.
    pub fn forget(&self, owner: Owner) -> io::Result<()> {
        self.ask(|done| Job::Forget(owner, done))
    }

    /// Removes the oldest there is until that gave back `bytes`, for the disk
    /// needs them, but nothing of this hour. Tells how many it gave back.
    ///
    /// # Errors
    ///
    /// When a file cannot be removed.
    pub fn shed(&self, bytes: u64) -> io::Result<u64> {
        self.ask(|done| Job::Shed(bytes, done))
    }

    /// Has the thread do the `job` that answers what it is given, and waits
    /// for that.
    fn ask<T>(&self, job: impl FnOnce(SyncSender<io::Result<T>>) -> Job) -> io::Result<T> {
        let (done, answer) = sync_channel(1);
        let sent = self.jobs.send(job(done));
        sent.map_err(|_| io::Error::other("the logs are closed"))?;
        answer.recv().map_err(io::Error::other)?
    }

    /// Why something could not be written, or a file removed, since this was
    /// last asked.
    #[must_use]
    pub fn trouble(&self) -> Option<String> {
        self.shared.trouble.lock().take()
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        // It ended already, if it does not take this.
        let _sent = self.jobs.send(Job::Stop);
        if let Some(writer) = self.writer.take() {
            let _ended = writer.join();
        }
    }
}

/// Where the calls of an app are logged.
#[derive(Debug, Clone)]
pub struct Keeping {
    owner: Arc<Owner>,
    gauge: Arc<Gauge>,
    jobs: Sender<Job>,
    shared: Arc<Shared>,
}

impl Keeping {
    /// Keeps `entry`, unless nothing is to be learned from it
    /// ([`Entry::is_quiet`]). Waits for nothing: it is dropped and counted
    /// when the app logs too much, or more waits to be written than may.
    pub fn keep(&self, entry: Entry) {
        if entry.is_quiet() {
            return;
        }
        let size = entry.size();
        let second = self.shared.began.elapsed().as_secs();
        if !self.gauge.admits(entry.request(), size, second) {
            return;
        }
        let waiting = &self.shared.waiting;
        let before = waiting.fetch_add(size, Ordering::Relaxed);
        let is_much = before.saturating_add(size) > MOST_WAITING;
        if is_much
            || self
                .jobs
                .send(Job::Keep(Arc::clone(&self.owner), Box::new(entry)))
                .is_err()
        {
            let _before = waiting.fetch_sub(size, Ordering::Relaxed);
            self.gauge.drop_one();
        }
    }
}

/// What the thread works with.
struct Writer {
    shelves: Shelves,
    shared: Arc<Shared>,
    /// What is not written yet, by app.
    filling: BTreeMap<Arc<Owner>, (Moment, Filling)>,
}

impl Writer {
    fn run(mut self, given: &Receiver<Job>) {
        self.look_over();
        let mut due = Instant::now().checked_add(IDLE);
        while let Ok(job) = until(given, due) {
            let was_empty = self.filling.is_empty();
            match job {
                Some(Job::Keep(owner, entry)) => self.keep(&owner, &entry),
                Some(Job::Flush(done)) => {
                    self.flush();
                    // Whoever asked may have gone.
                    let _told = done.send(());
                }
                Some(Job::Forget(owner, done)) => {
                    let _told = done.send(self.forget(&owner));
                }
                Some(Job::Shed(bytes, done)) => {
                    let _told = done.send(self.shelves.shed(Moment::now(), bytes));
                }
                Some(Job::Stop) => break,
                None => {
                    self.flush();
                    self.look_over();
                }
            }
            due = match (was_empty, self.filling.is_empty()) {
                (_, true) => Instant::now().checked_add(IDLE),
                (true, false) => Instant::now().checked_add(PATIENCE),
                (false, false) => due,
            };
        }
        self.flush();
    }

    /// Removes what there is of `owner`, written or not.
    fn forget(&mut self, owner: &Owner) -> io::Result<()> {
        let _unwritten = self.filling.remove(owner);
        let _gauge = self.shared.gauges.lock().remove(owner);
        self.shelves.forget(owner)
    }

    /// Takes in `entry`: what is written with it began in the same hour.
    fn keep(&mut self, owner: &Arc<Owner>, entry: &Entry) {
        let _before = self
            .shared
            .waiting
            .fetch_sub(entry.size(), Ordering::Relaxed);
        if !self.shared.gauges.lock().contains_key(owner) {
            // It was forgotten while this call ran.
            return;
        }
        let of_other = |(at, _): &(Moment, Filling)| at.hour() != entry.at().hour();
        if self.filling.get(owner).is_some_and(of_other) {
            self.write(owner);
        }
        let (_, filling) = self
            .filling
            .entry(Arc::clone(owner))
            .or_insert_with(|| (entry.at(), Filling::default()));
        let kept = filling.push(entry);
        if filling.is_full() {
            self.write(owner);
        }
        self.note(kept);
    }

    /// Writes what is not written yet of `owner`.
    fn write(&mut self, owner: &Arc<Owner>) {
        let gauge = self.shared.gauges.lock().get(owner).cloned();
        let dropped = gauge.map_or(0, |gauge| gauge.dropped());
        let now = Moment::now();
        let (at, filling) = match self.filling.remove(owner) {
            Some(filling) => filling,
            None if dropped > 0 => (now, Filling::default()),
            None => return,
        };
        let sealed = filling.sealed(dropped, now);
        let written = sealed.and_then(|block| self.shelves.append(owner, (at, now), &block));
        self.note(written);
    }

    /// Writes all that is not written yet, and what was dropped.
    fn flush(&mut self) {
        let owners: Vec<_> = self.shared.gauges.lock().keys().cloned().collect();
        for owner in owners {
            self.write(&owner);
        }
    }

    /// Removes the files that are not to be kept.
    fn look_over(&mut self) {
        let pruned = self.shelves.prune(Moment::now());
        self.note(pruned);
    }

    /// Notes why something could not be `done`.
    fn note(&self, done: io::Result<()>) {
        if let Err(error) = done {
            *self.shared.trouble.lock() = Some(error.to_string());
        }
    }
}

/// The next of the jobs `given`, or `None` when none came until `due`.
fn until(given: &Receiver<Job>, due: Option<Instant>) -> Result<Option<Job>, RecvTimeoutError> {
    let left = due.map_or(IDLE, |due| due.saturating_duration_since(Instant::now()));
    // What is due does not wait for the jobs that came already.
    if left.is_zero() {
        return Ok(None);
    }
    match given.recv_timeout(left) {
        Ok(job) => Ok(Some(job)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(gone @ RecvTimeoutError::Disconnected) => Err(gone),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::{fs, thread};

    use super::{Instant, Job, Logs, MOST_WAITING, PATIENCE, sync_channel, until};
    use crate::entry::tests::said;
    use crate::limits::tests::SMALL;
    use crate::{Entry, Level, Limits, Moment, Owner, Place, Position, Query, RequestId};

    fn owner(app: &str) -> Owner {
        Owner::new(Place::Space(1), app).unwrap()
    }

    fn line(text: &str) -> Entry {
        said(Moment::now().millis(), &[(Level::Info, text)])
    }

    fn found(logs: &Logs, app: &str) -> Vec<String> {
        let found = logs.find(&owner(app), &Query::last(100)).unwrap();
        let lines = found
            .entries()
            .iter()
            .flat_map(|entry| entry.lines().iter());
        lines.map(|line| line.text().to_owned()).collect()
    }

    fn open(dir: &Path) -> Logs {
        Logs::open(dir, Limits::default()).unwrap()
    }

    #[test]
    fn what_an_app_logs_counts_for_the_others_of_its_area() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let last = RequestId::hashed([255; 16]);
        let is_kept_after_much_of_another = |of: &dyn Fn(&str) -> Place| {
            let app = |app| logs.of(Owner::new(of(app), app).unwrap()).gauge;
            assert!(app("shop").admits(last, 1 << 30, 1));
            app("bank").admits(last, 1, 2)
        };
        let area = |prefix| Place::Area {
            shard: 1,
            prefix: [prefix].into(),
        };
        assert!(!is_kept_after_much_of_another(&|_| area(7)));
        assert!(is_kept_after_much_of_another(&|_| Place::Space(7)));
        let apart = |app: &str| area(if app == "shop" { 8 } else { 9 });
        assert!(is_kept_after_much_of_another(&apart));
    }

    #[test]
    fn what_a_call_logs_is_found_at_once_and_by_the_next_process() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        shop.keep(line("one"));
        shop.keep(said(Moment::now().millis(), &[]));
        logs.of(owner("other")).keep(line("else"));
        assert_eq!(logs.owners().unwrap(), [owner("other"), owner("shop")]);
        assert_eq!(found(&logs, "shop"), ["one"]);
        shop.keep(line("two"));
        assert_eq!(found(&logs, "shop"), ["one", "two"]);
        shop.keep(line("three"));
        drop(logs);
        // It goes nowhere, and holds nobody up.
        shop.keep(line("late"));
        let next = open(dir.path());
        assert_eq!(found(&next, "shop"), ["one", "two", "three"]);
        assert_eq!(found(&next, "other"), ["else"]);
        assert_eq!(next.owners().unwrap(), [owner("other"), owner("shop")]);
        assert_eq!(next.trouble(), None);
        let all = next.find(&owner("shop"), &Query::last(9)).unwrap();
        assert_eq!(all.entries().len(), 3, "the quiet call is not there");
        let later = next.after(&owner("shop"), Position::START, u64::MAX);
        assert_eq!(later.unwrap().into_parts().0.entries(), all.entries());
    }

    #[test]
    fn a_job_that_waits_comes_first_unless_something_is_due() {
        let (jobs, given) = sync_channel(1);
        jobs.send(Job::Stop).unwrap();
        let past = Some(Instant::now());
        assert!(matches!(until(&given, past), Ok(None)));
        assert!(matches!(until(&given, None), Ok(Some(Job::Stop))));
        drop(jobs);
        assert!(until(&given, None).is_err());
    }

    #[test]
    fn nothing_is_written_of_an_app_that_logged_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let _shop = logs.of(owner("shop"));
        assert_eq!(found(&logs, "shop"), [""; 0]);
        drop(logs);
        assert!(!dir.path().join("1/shop").exists());
    }

    #[test]
    fn what_nobody_asks_for_is_written_within_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        logs.of(owner("shop")).keep(line("one"));
        let began = Instant::now();
        while fs::read_dir(dir.path().join("1/shop")).is_err() {
            assert!(began.elapsed() < 20 * PATIENCE, "nothing was written");
            thread::yield_now();
        }
    }

    #[test]
    fn a_file_is_begun_for_each_hour() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        let before = Moment::now().before(3_600_000).millis();
        shop.keep(said(before, &[(Level::Info, "before")]));
        shop.keep(line("now"));
        assert_eq!(found(&logs, "shop"), ["before", "now"]);
        assert_eq!(fs::read_dir(dir.path().join("1/shop")).unwrap().count(), 2);
    }

    #[test]
    fn what_is_shed_is_told_and_nothing_of_this_hour_is() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        let before = Moment::now().before(3_600_000).millis();
        shop.keep(said(before, &[(Level::Info, "before")]));
        shop.keep(line("now"));
        assert_eq!(found(&logs, "shop"), ["before", "now"]);
        assert!(logs.shed(2).unwrap() > 2, "the whole file");
        assert_eq!(found(&logs, "shop"), ["now"]);
        assert_eq!(logs.shed(2).unwrap(), 0);
    }

    #[test]
    fn an_app_that_is_forgotten_logs_no_more_until_it_is_back() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        shop.keep(line("one"));
        assert_eq!(found(&logs, "shop"), ["one"]);
        shop.keep(line("two"));
        logs.forget(owner("shop")).unwrap();
        shop.keep(line("three"));
        assert_eq!(found(&logs, "shop"), [""; 0]);
        logs.of(owner("shop")).keep(line("four"));
        assert_eq!(found(&logs, "shop"), ["four"]);
    }

    //= docs/apps.md#read-its-logs
    //# `oleaph logs` says how many
    #[test]
    fn what_was_not_kept_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        let waiting = &logs.shared.waiting;
        let held = MOST_WAITING - line("one").size();
        let _none = waiting.fetch_add(held, super::Ordering::Relaxed);
        shop.keep(line("one"));
        assert_eq!(found(&logs, "shop"), ["one"], "as much as may wait");
        let _held = waiting.fetch_add(1, super::Ordering::Relaxed);
        shop.keep(line("two"));
        shop.keep(line("three"));
        let all = logs.find(&owner("shop"), &Query::last(9)).unwrap();
        assert_eq!((all.entries().len(), all.dropped()), (1, 2));
        let left = waiting.load(super::Ordering::Relaxed);
        assert_eq!(left, held + 1, "nothing of what came waits");
    }

    #[test]
    fn what_cannot_be_written_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        fs::create_dir_all(dir.path().join("1")).unwrap();
        fs::write(dir.path().join("1/shop"), "in the way").unwrap();
        logs.of(owner("shop")).keep(line("one"));
        assert_eq!(logs.find(&owner("shop"), &Query::last(9)).ok(), None);
        assert!(logs.trouble().is_some());
        assert_eq!(logs.trouble(), None);
    }

    //= docs/apps.md#read-its-logs
    //# A node keeps the logs of an app for 7 days
    #[test]
    fn files_too_old_are_removed_as_it_opens() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("1/shop");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("5-0"), "old").unwrap();
        drop(Logs::open(dir.path(), SMALL).unwrap());
        assert!(!folder.join("5-0").exists());
    }

    #[test]
    fn a_block_is_written_once_it_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let logs = open(dir.path());
        let shop = logs.of(owner("shop"));
        let long = "x".repeat(16 << 10);
        for _ in 0..40 {
            shop.keep(line(&long));
        }
        assert_eq!(found(&logs, "shop").len(), 40);
        let mut file = fs::read_dir(dir.path().join("1/shop")).unwrap();
        let path = file.next().unwrap().unwrap().path();
        let blocks = crate::block::blocks(&mut fs::File::open(path).unwrap()).unwrap();
        assert!(blocks.len() >= 3, "{}", blocks.len());
    }
}
