//! Queries that change nothing, run near what they read.
//!
//! A query that follows edges from shard to shard costs whoever runs it a
//! round trip for each time it leaves one. So where several shards hold a
//! graph, whoever asks sends the query to a node that leads one of them,
//! which goes on between the shards from there: it leads some of the others
//! too, and is close to the rest.
//!
//! The query is of the moment at which whoever asks would read. So it finds
//! what they have done before, whatever the time is at the node, and may run
//! anywhere as often as it likes. A node that does not answer it, whyever,
//! leaves it to whoever asks, who also learns then why there is no answer. A
//! node gives up a query that takes long, and is not sent the same again for a
//! while.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::{Either, select};
use oleaph_client::{Shards, Snapshot};
use oleaph_gql::{Answer, Parsed, Query, Value};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use super::edits::PATIENCE;
use super::sight::When;
use super::{Counted, Queries, Unanswered};
use crate::asker::Asking;
use crate::sent::{Counting, Ran, Report, Task, Written};

/// Whoever is told how much a query read.
pub(super) trait Noting: Sync {
    /// `query` read so many `rows`.
    fn note(&self, rows: u64, query: &Query);
}

impl Noting for Counted {
    fn note(&self, rows: u64, query: &Query) {
        self.read(rows, || query.indexes());
    }
}

/// How much the run of a query that counts read.
#[derive(Debug, Default)]
struct Rows(AtomicU64);

impl Noting for Rows {
    fn note(&self, rows: u64, _query: &Query) {
        self.0.store(rows, Ordering::Relaxed);
    }
}

impl<S: Shards> Queries<'_, S> {
    /// The answer of `space` to `parsed` with `parameters`, as of `when`,
    /// which changes nothing: of a node near what it reads, or as
    /// [`Self::look`] finds it.
    pub(super) async fn seen(
        &self,
        space: SpaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
        (when, counted): (When, &Counted),
    ) -> Result<Answer, Unanswered> {
        let moment = when.moment(self.access.shards());
        let sent = self.send((space, moment), (parsed, parameters)).await;
        let Some((answer, rows)) = sent else {
            return self
                .look(space, (parsed, parameters), (when, counted))
                .await;
        };
        let catalog = self.access.latest(space);
        let query = OnceCell::new();
        counted.read(rows, || {
            let query = query.get_or_init(|| Query::new(parsed, &catalog, parameters).ok());
            query.as_ref().map_or_else(BTreeSet::new, Query::indexes)
        });
        Ok(answer)
    }

    /// Has a leader's node run `parsed` with `parameters` over `space` as of
    /// `moment`: the answer, and how much was read for it. `None` when it is to
    /// run here instead.
    async fn send(
        &self,
        (space, moment): (SpaceId, Deadline),
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
    ) -> Option<(Answer, u64)> {
        let (shards, text) = (self.access.shards(), parsed.text());
        let snapshot = Snapshot::at(shards, space, moment);
        let shard = snapshot.errand()?;
        if !self.access.is_for_another(space, text) {
            return None;
        }
        let task = Task::Read(space, moment);
        let asked = [(parsed.clone(), parameters)];
        let asked = self.access.encode(&task, &asked).ok()?;
        let since = shards.now();
        let sent = snapshot.sent(shard, asked).await;
        if sent.is_none() || since.after(PATIENCE) <= shards.now() {
            self.access.lasted(space, text);
        }
        let ran = Ran::decode(&sent?).ok()?;
        let Report::Done(answers) = ran.report else {
            return None;
        };
        let [answer] = <[Answer; 1]>::try_from(answers).ok()?;
        Some((answer, ran.reads.first().copied().unwrap_or_default()))
    }

    /// What becomes of `texts`, which are to be answered as of `moment`; `None`
    /// when whoever sent them is to run them, or is `gone`.
    pub(super) async fn report(
        &self,
        gone: impl Future<Output = ()> + Send,
        (space, moment): (SpaceId, Deadline),
        (asking, counting): (Asking, Counting),
        texts: &[Written],
    ) -> Option<Ran> {
        let [(text, parameters)] = texts else {
            return None;
        };
        let counted =
            (counting == Counting::Run).then(|| self.access.begin(space, (text, parameters)));
        let theirs = Queries {
            access: self.access.of(asking),
        };
        let read = Rows::default();
        let answered = async {
            if self.access.shards().assurance(space).is_none() {
                // Nobody here had to know it yet.
                let _shards = self.access.shards().refresh().await;
            }
            let parsed = theirs.access.parsed(text).ok()?;
            let when = When::Then(moment);
            let answer = theirs
                .look(space, (&parsed, parameters), (when, &read))
                .await;
            answer.ok()
        };
        // Whoever sent it does not wait for longer.
        let (gone, late) = (pin!(gone), pin!(self.access.shards().pause(PATIENCE)));
        let answer = match select(select(gone, late), pin!(answered)).await {
            Either::Left(_) => None,
            Either::Right((answer, _)) => answer,
        };
        let Some(answer) = answer else {
            // It runs again, where it was asked.
            counted.into_iter().for_each(Counted::forget);
            return None;
        };
        if let Some(counted) = counted {
            counted.answered(&answer);
        }
        Some(Ran {
            report: Report::Done(vec![answer]),
            reads: vec![read.0.load(Ordering::Relaxed)],
        })
    }
}
