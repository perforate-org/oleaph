//! Following a table: its rows once, and its changes from then on.
//!
//! Every document is what the last thing said of its row: a change in the
//! log, or a row that was read. A row that was read may be older than a
//! change that the log told of before, as a transaction is in the log
//! a little before others see it. [`Touched`] knows those, and such a row is
//! passed over.

mod batch;
mod opening;

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

use self::batch::{Batch, Fate};
use self::opening::Opened;
use crate::record::{Phase, Record, Then};
use crate::rows::key::Key;
use crate::rows::{Row, Told};
use crate::seen::snapshot::Snapshot;
use crate::seen::touched::Touched;
use crate::sink::Sink;
use crate::source::Source;
use crate::status::{State, Status, tell};
use crate::table::{Found, Table};
use crate::trouble::Trouble;
use crate::wire::log::Lsn;
use crate::wire::{Connection, Following, Rows};

/// How long nothing may come before the database is told that this is still
/// there.
const QUIET: Duration = Duration::from_secs(10);

/// How long to wait before asking again for what others did not see.
const SOON: Duration = Duration::from_millis(50);

/// How often the table is looked at: what changes its columns is not in the
/// log until a row changes.
const LOOK: Duration = Duration::from_secs(30);

/// The pauses after it failed: the first, and the longest.
const PAUSES: (Duration, Duration) = (Duration::from_millis(500), Duration::from_secs(60));

/// How many rows are read again, or looked for, at once.
const AGAIN: usize = 200;

/// How many bytes of rows are read at once, about.
const PART: usize = 4 << 20;

/// How many rows are read at once: at first, and at most.
const ROWS: (u32, u32) = (50, 20_000);

/// Follows `source` and keeps its documents in `sink`, telling `status` how
/// far it is. It goes on until it is dropped, which it may be at any time.
pub async fn follow<S: Sink>(source: &Source, sink: &S, status: &watch::Sender<Status>) {
    let mut last = None;
    loop {
        let Err(trouble) = attempt(source, sink, status).await;
        let error = trouble.to_string();
        status.send_modify(|status| status.state = State::Failing { error });
        let now = status.borrow().clone();
        let pause = pause_at(&now, last.as_ref());
        sleep(pause).await;
        last = Some((pause, now));
    }
}

/// How long to wait after a trouble at `now`, where the `last` wait was so
/// long, and after a trouble then.
fn pause_at(now: &Status, last: Option<&(Duration, Status)>) -> Duration {
    let (first, longest) = PAUSES;
    match last {
        // If it got somewhere, this is another trouble.
        Some((last, then)) if !now.is_past(then) => last.saturating_mul(2).min(longest),
        _ => first,
    }
}

/// Nothing: it never ends well.
enum Never {}

async fn attempt<S: Sink>(
    source: &Source,
    sink: &S,
    status: &watch::Sender<Status>,
) -> Result<Never, Trouble> {
    let opened = opening::open(source, sink, status).await?;
    Follower::new(source, sink, status, opened).run().await
}

/// What a document is now.
enum Now {
    Gone,
    There(String),
    Unknown,
}

struct Follower<'a, S> {
    source: &'a Source,
    sink: &'a S,
    status: &'a watch::Sender<Status>,
    /// Where statements are asked.
    asking: Connection,
    log: Following,
    table: Table,
    record: Record,
    batch: Batch,
    /// Which transactions were seen when it was last asked.
    snapshot: Snapshot,
    touched: Touched,
    /// The rows that changed in a way that the log did not tell.
    again: BTreeMap<String, Key>,
    /// Up to where the log is done but for the rows of `again`.
    done: Lsn,
    /// How many rows to read next.
    most: u32,
    looked: Instant,
}

impl<'a, S: Sink> Follower<'a, S> {
    fn new(
        source: &'a Source,
        sink: &'a S,
        status: &'a watch::Sender<Status>,
        opened: Opened,
    ) -> Self {
        let Opened {
            asking,
            log,
            table,
            record,
            snapshot,
        } = opened;
        let done = log.done();
        Self {
            source,
            sink,
            status,
            asking,
            log,
            batch: Batch::new(),
            table,
            record,
            snapshot,
            touched: Touched::default(),
            again: BTreeMap::new(),
            done,
            most: ROWS.0,
            looked: Instant::now(),
        }
    }

    /// Tells the status what is done now.
    fn show(&self) {
        let state = match self.record.phase {
            Phase::Opening(_) => State::Starting,
            Phase::Copying { .. } | Phase::Sweeping { .. } => State::Copying,
            Phase::Following => State::Following,
        };
        self.tell(|status| status.state = state);
    }

    /// Has the status change as `change` does, if that is a change.
    fn tell(&self, change: impl FnOnce(&mut Status)) {
        tell(self.status, change);
    }

    /// Takes what comes in the log, and copies a part of the table each time
    /// until it is all copied.
    async fn run(mut self) -> Result<Never, Trouble> {
        self.show();
        loop {
            self.gather().await?;
            self.apply().await?;
            self.read_again().await?;
            self.settle().await?;
            self.look().await?;
            self.copy().await?;
        }
    }

    /// Takes the changes that came.
    async fn gather(&mut self) -> Result<(), Trouble> {
        let mut patience = patience(&self.record.phase, &self.touched, &self.again);
        while !self.batch.is_full() {
            let Ok(sent) = timeout(patience, self.log.next()).await else {
                break;
            };
            self.batch
                .take(sent?, &self.table, &self.snapshot, &mut self.touched)?;
            patience = Duration::ZERO;
        }
        Ok(())
    }

    /// Has the documents be as the batch tells.
    async fn apply(&mut self) -> Result<(), Trouble> {
        let gathered = self.batch.empty();
        if gathered.is_emptied() {
            self.sink.clear().await.map_err(Trouble::Shelf)?;
            self.again.clear();
        }
        let changes = gathered.changes();
        let fates = gathered.into_fates();
        let ids: Vec<String> = fates.keys().cloned().collect();
        let stored = self.stored(ids).await?;
        let mut documents = Vec::new();
        for ((id, fate), before) in fates.into_iter().zip(stored) {
            match fulfil(&mut self.again, (&id, before.as_deref()), fate)? {
                Now::Gone => documents.push((id, None, before)),
                Now::There(document) => documents.push((id, Some(document), before)),
                Now::Unknown => {}
            }
        }
        self.write(documents).await?;
        self.tell(|status| status.changes = status.changes.saturating_add(changes));
        Ok(())
    }

    async fn stored(&self, ids: Vec<String>) -> Result<Vec<Option<String>>, Trouble> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.sink.stored(ids).await.map_err(Trouble::Shelf)
    }

    /// Gives the sink each of `documents`, by its id, that is not as it was
    /// before.
    async fn write(
        &self,
        documents: Vec<(String, Option<String>, Option<String>)>,
    ) -> Result<(), Trouble> {
        let changed = documents
            .into_iter()
            .filter(|(_, document, before)| document != before);
        let changed: Vec<_> = changed.map(|(id, document, _)| (id, document)).collect();
        if changed.is_empty() {
            return Ok(());
        }
        let skipped = self.sink.apply(changed).await.map_err(Trouble::Shelf)?;
        self.tell(|status| status.skipped = status.skipped.saturating_add(skipped));
        Ok(())
    }

    /// Reads the rows of which the log did not tell enough.
    async fn read_again(&mut self) -> Result<(), Trouble> {
        let asked: Vec<Key> = self.again.values().cloned().collect();
        for keys in asked.chunks(AGAIN) {
            let (snapshot, rows) = self.read(&self.table.rows_of(keys)).await?;
            let (mut rows, _) = self.table.documents(rows)?;
            let ids = keys.iter().map(Key::id);
            let ids: Vec<String> = ids
                .filter(|id| !self.touched.is_newer(id, &snapshot))
                .collect();
            let stored = self.stored(ids.clone()).await?;
            let documents = ids.iter().zip(stored);
            let documents = documents.map(|(id, before)| (id.clone(), rows.remove(id), before));
            self.write(documents.collect()).await?;
            for id in &ids {
                let _read = self.again.remove(id);
            }
        }
        Ok(())
    }

    /// The rows that `statement` reads, and what they show.
    async fn read(&mut self, statement: &str) -> Result<(Snapshot, Rows), Trouble> {
        let mut answers = self
            .asking
            .ask(&format!(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; \
                 SELECT pg_catalog.pg_current_snapshot(); {statement}; COMMIT"
            ))
            .await?
            .into_iter()
            .skip(1);
        let snapshot = answers.next().and_then(|rows| first(&rows)?.parse().ok());
        let snapshot = snapshot.ok_or(Trouble::Unexpected("no snapshot"))?;
        let rows = answers.next().ok_or(Trouble::Unexpected("no rows"))?;
        Ok((snapshot, rows))
    }

    /// Asks which transactions are seen now, and tells the database up to
    /// where its log is done.
    async fn settle(&mut self) -> Result<(), Trouble> {
        let (snapshot, end) = opening::now(&mut self.asking).await?;
        self.snapshot = snapshot;
        if let Some(done) = self.touched.settle(&self.snapshot) {
            self.done = done;
        }
        if self.touched.is_settled()
            && let Some(reached) = self.batch.reached()
        {
            self.done = self.done.max(reached);
        }
        if self.again.is_empty() {
            self.log.finish(self.done);
        }
        let behind = end.since(self.log.done());
        self.tell(|status| status.behind = behind);
        self.log.acknowledge().await
    }

    /// Sees whether the table has other columns now.
    async fn look(&mut self) -> Result<(), Trouble> {
        if !is_due(&self.batch, self.looked.elapsed()) {
            return Ok(());
        }
        self.looked = Instant::now();
        let found = Found::find(&mut self.asking, self.source.table()).await?;
        if found.id() != self.record.place.table {
            return Err(Trouble::Unfit("another table has its name now".to_owned()));
        }
        let publication = self.record.publication();
        let view = self.source.view();
        let table = found.shown_by(&mut self.asking, publication, view).await?;
        if table.key() != self.record.key {
            return Err(Trouble::Unfit("the table has another key now".to_owned()));
        }
        self.table = table;
        self.batch.lay_out(&self.table);
        let making = self.table.making();
        if making != self.record.making {
            self.record.making = making;
            self.record.phase = Phase::Copying {
                after: None,
                then: Then::Sweep,
            };
            self.keep().await?;
        }
        Ok(())
    }

    /// Keeps the record.
    async fn keep(&self) -> Result<(), Trouble> {
        self.show();
        opening::keep(self.sink, &self.record).await
    }

    /// Goes on with what the phase has it do beside taking changes.
    async fn copy(&mut self) -> Result<(), Trouble> {
        self.record.phase = match self.record.phase.clone() {
            Phase::Opening(then) => Phase::Copying { after: None, then },
            Phase::Copying { after, then } => self.copy_after(after, then).await?,
            Phase::Sweeping { after } => self.sweep_after(after).await?,
            Phase::Following => return Ok(()),
        };
        self.keep().await
    }

    /// Copies the rows that follow the one of `after`.
    async fn copy_after(&mut self, after: Option<Key>, then: Then) -> Result<Phase, Trouble> {
        let statement = self.table.rows_after(after.as_ref(), self.most);
        let (snapshot, rows) = self.read(&statement).await?;
        let (read, asked) = (rows.len(), self.most);
        let (documents, last) = self.table.documents(rows)?;
        let bytes = documents.values().map(String::len).sum();
        self.most = more(self.most, bytes);
        let (ids, documents): (Vec<_>, Vec<_>) = documents
            .into_iter()
            .filter(|(id, _)| !self.touched.is_newer(id, &snapshot))
            .unzip();
        for id in &ids {
            let _read = self.again.remove(id);
        }
        let stored = self.stored(ids.clone()).await?;
        let documents = ids.into_iter().zip(documents).zip(stored);
        let documents = documents.map(|((id, document), before)| (id, Some(document), before));
        self.write(documents.collect()).await?;
        self.tell(|status| {
            let read = u64::try_from(read).unwrap_or(u64::MAX);
            status.copied = status.copied.saturating_add(read);
        });
        let is_whole = usize::try_from(asked).is_ok_and(|asked| read < asked);
        Ok(match (is_whole, then) {
            (false, then) => Phase::Copying { after: last, then },
            (true, Then::Sweep) => Phase::Sweeping { after: None },
            (true, Then::Follow) => Phase::Following,
        })
    }

    /// Removes those of the documents that follow `after` whose rows are
    /// gone.
    async fn sweep_after(&mut self, after: Option<String>) -> Result<Phase, Trouble> {
        let ids = self.sink.ids(after).await.map_err(Trouble::Shelf)?;
        let Some(last) = ids.last().cloned() else {
            return Ok(Phase::Following);
        };
        for part in ids.chunks(AGAIN) {
            let statement = self.table.keys_among(part);
            let (snapshot, rows) = self.read(&statement).await?;
            let there = Table::ids(rows);
            let gone = part.iter().filter(|id| !there.contains(*id));
            let gone = gone.filter(|id| !self.touched.is_newer(id, &snapshot));
            // Whatever they are, they are not what they are to be: nothing.
            let gone = gone.map(|id| (id.clone(), None, Some(String::new())));
            self.write(gone.collect()).await?;
        }
        Ok(Phase::Sweeping { after: Some(last) })
    }
}

/// What `fate` has the document `id` be, which was `before`. It is unknown if
/// only the database can say, and then among the rows to read `again`.
fn fulfil(
    again: &mut BTreeMap<String, Key>,
    (id, before): (&str, Option<&str>),
    fate: Fate,
) -> Result<Now, Trouble> {
    let (key, mut row) = match fate {
        Fate::Gone => {
            let _known = again.remove(id);
            return Ok(Now::Gone);
        }
        Fate::Unsaid(key) => {
            let _known = again.insert(id.to_owned(), key);
            return Ok(Now::Unknown);
        }
        Fate::Row(key, row) => (key, row),
    };
    // A document that is itself to be read again says nothing.
    let before = before.filter(|_| !again.contains_key(id));
    if let Some(before) = before.and_then(Row::read) {
        row.fill(&before);
    }
    if row.told() == Told::InPart {
        let _known = again.insert(id.to_owned(), key);
        return Ok(Now::Unknown);
    }
    let _known = again.remove(id);
    Ok(Now::There(row.document(id)?))
}

/// How long to wait in `phase` for the log to go on, where `touched` is what
/// others may not see yet, and `again` the rows to read again.
fn patience(phase: &Phase, touched: &Touched, again: &BTreeMap<String, Key>) -> Duration {
    match phase {
        Phase::Following if touched.is_settled() && again.is_empty() => QUIET,
        Phase::Following => SOON,
        Phase::Opening(_) | Phase::Copying { .. } | Phase::Sweeping { .. } => Duration::ZERO,
    }
}

/// Whether to look at the table, `since` the last time, where `batch` was read
/// from its log.
fn is_due(batch: &Batch, since: Duration) -> bool {
    batch.is_laid_out_otherwise() || since >= LOOK
}

/// The one value of the first of `rows`.
fn first(rows: &Rows) -> Option<&str> {
    rows.first()?.first()?.as_deref()
}

/// How many rows to read next, if `rows` of them were `bytes` long.
fn more(rows: u32, bytes: usize) -> u32 {
    let fitting = PART.checked_div(bytes).unwrap_or(2).min(2);
    let fitting = u32::try_from(fitting).unwrap_or(2);
    if fitting == 0 {
        rows.div_euclid(2).max(1)
    } else {
        rows.saturating_mul(fitting).min(ROWS.1)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::{
        Batch, Fate, Key, LOOK, Lsn, Now, PART, Phase, QUIET, ROWS, Row, SOON, Snapshot, Status,
        Touched, fulfil, is_due, more, patience, pause_at,
    };
    use crate::rows::value::Kind;
    use crate::wire::change::Cell;

    const HALF: usize = PART >> 1;

    #[test]
    fn a_table_is_looked_at_once_in_a_while() {
        let batch = Batch::new();
        assert!(!is_due(&batch, Duration::ZERO));
        assert!(!is_due(&batch, LOOK.saturating_sub(SOON)));
        assert!(is_due(&batch, LOOK));
        assert!(is_due(&batch, LOOK.saturating_add(SOON)));
    }

    #[test]
    fn what_the_log_leaves_out_is_as_before_unless_that_is_old() {
        let columns = [("id", Kind::Number), ("long", Kind::Text)];
        let columns = columns.map(|(name, kind)| (name.to_owned(), kind));
        let cells = [Cell::Text("1".to_owned()), Cell::Unchanged];
        let key = || Key::new(vec!["1".to_owned()]);
        let mut again = BTreeMap::new();
        let mut now = |before: Option<&str>, fate: Fate| {
            let now = fulfil(&mut again, ("1", before), fate).unwrap();
            let document = match now {
                Now::There(document) => Some(document),
                Now::Gone => Some("gone".to_owned()),
                Now::Unknown => None,
            };
            (document, again.len())
        };
        let row = || Fate::Row(key(), Row::new(&columns, &cells));
        let before = r#"{"id":1,"long":"x"}"#;
        assert_eq!(now(Some(before), row()), (Some(before.to_owned()), 0));
        assert_eq!(now(None, row()), (None, 1));
        assert_eq!(now(Some(before), row()), (None, 1), "it is old");
        assert_eq!(now(None, Fate::Gone), (Some("gone".to_owned()), 0));
        assert_eq!(now(Some(before), Fate::Unsaid(key())), (None, 1));
        let whole = [Cell::Text("1".to_owned()), Cell::Null];
        let whole = Fate::Row(key(), Row::new(&columns, &whole));
        let empty = r#"{"id":1,"long":null}"#.to_owned();
        assert_eq!(now(Some(before), whole), (Some(empty), 0));
    }

    #[test]
    fn only_what_is_all_done_waits_long() {
        let snapshot: Snapshot = "10:10:".parse().unwrap();
        let (settled, mut unseen) = (Touched::default(), Touched::default());
        unseen.end(snapshot.nearest(10), Lsn::new(1));
        let key = Key::new(vec!["1".to_owned()]);
        let (none, one) = (BTreeMap::new(), BTreeMap::from([(key.id(), key)]));
        let following = Phase::Following;
        assert_eq!(patience(&following, &settled, &none), QUIET);
        assert_eq!(patience(&following, &unseen, &none), SOON);
        assert_eq!(patience(&following, &settled, &one), SOON);
        let sweeping = Phase::Sweeping { after: None };
        assert_eq!(patience(&sweeping, &settled, &none), Duration::ZERO);
    }

    #[test]
    fn pauses_grow_up_to_a_minute_while_nothing_is_done() {
        let (before, now) = (Status::default(), Status::default());
        let after = |last: Duration| pause_at(&now, Some(&(last, before.clone())));
        let first = pause_at(&now, None);
        assert_eq!(first, Duration::from_millis(500));
        assert_eq!(after(first), Duration::from_secs(1));
        assert_eq!(after(Duration::from_secs(40)), Duration::from_secs(60));
        assert_eq!(after(Duration::from_secs(60)), Duration::from_secs(60));
        let mut further = now.clone();
        further.copied = 1;
        let last = (Duration::from_secs(40), before.clone());
        assert_eq!(pause_at(&further, Some(&last)), first);
    }

    #[test]
    fn parts_grow_until_they_are_large_enough() {
        assert_eq!(more(500, 0), 1000);
        assert_eq!(more(500, HALF), 1000);
        assert_eq!(more(500, HALF + 1), 500);
        assert_eq!(more(500, PART), 500);
        assert_eq!(more(500, PART + 1), 250);
        assert_eq!(more(1, PART * 9), 1);
        assert_eq!(more(ROWS.1, 0), ROWS.1);
    }
}
