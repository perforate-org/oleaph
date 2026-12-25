//! [`Board`] on keys next to a Plot.

use std::collections::BTreeSet;
use std::sync::Arc;

use lenticel_core::{Board, BoardError, MOST_OFFERS, Offer};
use oleaph_client::Shards;
use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, Deadline, Ends, Lives, Op, Script, When};
use tokio::runtime::Handle;

use crate::names::{Names, WorkerName};
use crate::reached::Reached;

/// Where the runners of a worker leave what its Plot missed, among all that
/// reach the cluster.
///
/// An offer lives until nobody may keep its event any more. The keys lie in
/// the Plot's slot, but are none of its own: a claim does not read them.
#[derive(Debug)]
pub struct OleaphBoard<S> {
    reached: Reached<S>,
    names: Names,
}

impl<S: Shards + Send + 'static> OleaphBoard<S> {
    /// The board of `worker` in `namespace`, reached as
    /// [`OleaphPlot::new`](crate::OleaphPlot::new) says.
    #[must_use]
    pub fn new(
        shards: Arc<S>,
        namespace: NamespaceId,
        worker: &WorkerName,
        runtime: Handle,
    ) -> Self {
        Self {
            reached: Reached::new(shards, namespace, runtime),
            names: Names::of(worker),
        }
    }

    fn write(&self, op: Op) -> Result<(), BoardError> {
        let ran = self.reached.run(Script::new().then(op));
        ran.map(drop).map_err(|error| failed(&error))
    }
}

impl<S: Shards + Send + 'static> Board for OleaphBoard<S> {
    fn known(&mut self, digests: &[[u8; 32]]) -> Result<BTreeSet<[u8; 32]>, BoardError> {
        let reads = digests.iter().map(|digest| Op::Get {
            key: self.names.known(digest),
        });
        let script = reads.fold(Script::new(), Script::then);
        let answers = self.reached.run(script).map_err(|error| failed(&error))?;
        let known = digests.iter().zip(answers);
        let known = known.filter(|(_, answer)| matches!(answer, Answer::Value(Some(_))));
        Ok(known.map(|(digest, _)| *digest).collect())
    }

    fn leave(&mut self, offer: &Offer) -> Result<(), BoardError> {
        // Runners that leave some at the same time may exceed it by a few.
        if self.offers()?.len() >= MOST_OFFERS {
            return Ok(());
        }
        let known = offer.identity().known();
        self.write(Op::Put {
            key: self.names.offer(known.digest()),
            value: postcard::to_stdvec(offer).map_err(|error| failed(&error))?,
            when: When::Absent,
            lives: Lives::Ending(Ends::At(Deadline::from_millis(known.until_ms()))),
        })
    }

    fn offers(&mut self) -> Result<Vec<Offer>, BoardError> {
        let span = self.names.offers();
        let span = span.ok_or_else(|| BoardError::new("no place for offers"))?;
        let entries = self.reached.range(span).map_err(|error| failed(&error))?;
        let offers = entries
            .iter()
            .map(|(_, value)| postcard::from_bytes::<Offer>(value));
        let offers: Result<Vec<_>, _> = offers.collect();
        let mut offers = offers.map_err(|error| failed(&error))?;
        offers.sort_by_key(|offer| offer.identity().arrived_ms());
        Ok(offers)
    }

    fn remove(&mut self, digest: &[u8; 32]) -> Result<(), BoardError> {
        self.write(Op::Take {
            key: self.names.offer(digest),
        })
    }

    fn post(&mut self, notice: &[u8]) -> Result<(), BoardError> {
        self.write(Op::Put {
            key: self.names.notice(),
            value: notice.to_vec(),
            when: When::Always,
            lives: Lives::Ending(Ends::Never),
        })
    }

    fn notice(&mut self) -> Result<Option<Vec<u8>>, BoardError> {
        let read = self.reached.get(self.names.notice());
        read.map_err(|error| failed(&error))
    }
}

fn failed(error: &impl std::error::Error) -> BoardError {
    BoardError::new(error.to_string())
}
