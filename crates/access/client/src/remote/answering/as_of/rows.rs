//! Rows of a query, taken as far as a shard leads.

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_gql::{
    Apart, Distance, Fragment, Going, Graph, Listing, Mark, Page, Paged, RecordOf, Room, Scored,
    Scoring, Stage, Stretch,
};
use oleaph_graph::{Ask, GlobalVertexId, Refusal, Vgp};
use oleaph_storage::Keys;

use super::part::{Part, Unread};
use super::{Blind, MOST_AT_ONCE, TURNS};
use crate::remote::MOST_LATEST;

impl<M: Keys> Part<'_, M> {
    /// Why nothing is read when the shard does not hold `vgp`.
    fn apart(&self, vgp: Vgp) -> Result<(), Apart<Unread<M::Error>>> {
        if self.holds(vgp) {
            Ok(())
        } else {
            Err(Apart::Elsewhere(vgp))
        }
    }
}

impl<M: Keys> Graph for Part<'_, M> {
    type Error = Apart<Unread<M::Error>>;

    const DISTANCE: Distance = Distance::Near;

    fn has(&self, vgp: Vgp) -> bool {
        self.holds(vgp)
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Self::Error> {
        for ask in asks {
            self.apart(ask.read().vgp())?;
        }
        Ok(self.answers(asks)?)
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        let held = self.records_within(records, usize::MAX).await?;
        // There is always room for as much as there can be.
        Ok(held.unwrap_or_default())
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Self::Error> {
        let mut left = most;
        let mut held = Vec::with_capacity(records.len());
        for record in records {
            self.apart(record.vgp())?;
            let value = self.value(&record.key())?;
            let Some(rest) = left.checked_sub(value.as_ref().map_or(0, Vec::len)) else {
                return Ok(None);
            };
            left = rest;
            held.push(value);
        }
        Ok(Some(held))
    }

    async fn vertices(
        &self,
        _label: Option<NodeLabel>,
    ) -> Result<Vec<GlobalVertexId>, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn listing(&self, _stretches: &[Stretch]) -> Result<Listing, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn scored(&self, _scorings: &[Scoring]) -> Result<Vec<Scored>, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Self::Error> {
        let mut found = Vec::with_capacity(pages.len());
        for page in pages {
            self.apart(page.partition)?;
            let mark = self.value(&Mark::key(page.partition))?;
            found.push(Paged {
                mark: Mark::decode(mark.as_deref()).map_err(|_| Unread::Unlike)?,
                entries: self.entries(page)?,
            });
        }
        Ok(found)
    }
}

/// Rows of a query on their way through a shard, some at a time.
#[derive(Debug)]
pub(super) struct Rows {
    going: Going,
    /// How often they may go on yet.
    turns: u32,
}

impl Rows {
    /// The rows of the fragment that `bytes` are, all of which want
    /// partitions in `part`, which take their memory of `room`.
    pub(super) fn begin<M: Keys>(
        part: &Part<'_, M>,
        bytes: &[u8],
        room: Room,
    ) -> Result<Self, Blind<M::Error>> {
        let fragment = Fragment::decode(bytes).map_err(|error| unfit(&error))?;
        let mut rows = 0_usize;
        for vgp in fragment.partitions() {
            rows = rows.saturating_add(1);
            if !part.holds(vgp) {
                return Err(Blind::Elsewhere);
            }
        }
        if rows > MOST_LATEST {
            return Err(Blind::Unfit(format!("{rows} rows in a call")));
        }
        let going = Going::begin(fragment).map_err(|error| unfit(&error))?;
        Ok(Self {
            going: going.in_room(room),
            turns: TURNS,
        })
    }

    /// Takes them on in `part`, for a turn.
    pub(super) fn go<M: Keys>(&mut self, part: &Part<'_, M>) -> Result<Stage, Blind<M::Error>> {
        // The part is at hand, so nothing here waits.
        let gone = self.going.go(part, MOST_AT_ONCE).now_or_never();
        let stage = gone.ok_or_else(|| unfit(&"the rows wait for something"))??;
        self.turns = self.turns.saturating_sub(1);
        Ok(if self.turns == 0 { Stage::Over } else { stage })
    }

    /// Where they came to: the bytes of a [`Carried`](oleaph_gql::Carried).
    pub(super) fn finish<E>(self) -> Result<Vec<u8>, Blind<E>> {
        self.going.finish().encode().map_err(|error| unfit(&error))
    }
}

/// It is no look at all, for `why`.
pub(super) fn unfit<E>(why: &impl ToString) -> Blind<E> {
    Blind::Unfit(why.to_string())
}
