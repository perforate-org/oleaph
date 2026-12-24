//! Rows of a query, taken as far as a shard leads.

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_gql::{Apart, Fragment, Going, Graph, Stage, record_key};
use oleaph_graph::{Ask, GlobalVertexId, Refusal, Vgp};
use oleaph_storage::Keys;

use super::Blind;
use super::part::{Part, Unread};
use crate::remote::MOST_LATEST;

/// How many steps rows take and how many rows are made of them, both
/// counted together, while the shard does nothing else: about a
/// millisecond's worth, as [`MOST_LATEST`] reads are.
const MOST_AT_ONCE: usize = 1 << 10;

/// How often the shard goes on with the rows of one call.
const TURNS: u32 = 16;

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

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Self::Error> {
        let mut finds = Vec::with_capacity(asks.len());
        for ask in asks {
            let read = ask.read();
            self.apart(read.vgp())?;
            finds.push(match self.vertex(&read)? {
                Ok(found) => Ok(A::found(found).ok_or(Unread::Unlike)?),
                Err(refusal) => Err(refusal),
            });
        }
        Ok(finds)
    }

    async fn records(
        &self,
        vertices: &[GlobalVertexId],
    ) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        let mut records = Vec::with_capacity(vertices.len());
        for vertex in vertices {
            self.apart(vertex.vgp())?;
            records.push(self.value(&record_key(*vertex))?);
        }
        Ok(records)
    }

    async fn vertices(
        &self,
        _label: Option<NodeLabel>,
    ) -> Result<Vec<GlobalVertexId>, Self::Error> {
        Err(Apart::Everywhere)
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
    /// partitions in `part`.
    pub(super) fn begin<M: Keys>(
        part: &Part<'_, M>,
        bytes: &[u8],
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
        Ok(Self {
            going: fragment.begin().map_err(|error| unfit(&error))?,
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
fn unfit<E>(why: &impl ToString) -> Blind<E> {
    Blind::Unfit(why.to_string())
}
