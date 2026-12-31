//! What was read once, and whether it is still so.

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use oleaph_client::Shards;
use oleaph_storage::Deadline;

use crate::ears::{Ears, Watch};
use crate::listening::{Listening, Noted, Watched};

/// Something that is read from some shards.
pub trait Once<S>: Sync {
    /// What it finds.
    type Found: Send;

    /// What it finds by what `shards` hold, which are read as of one moment.
    fn read(&self, shards: &Listening<'_, S>) -> impl Future<Output = Self::Found> + Send;
}

/// What something that was read rests on, all of which is watched for as long
/// as this is there.
#[derive(Debug)]
pub struct Rest {
    watches: Vec<Watch>,
    /// The first moment at which some of it is gone, though nothing changes.
    until: Option<Deadline>,
}

impl Rest {
    /// What was `noted`; `None` when some of it may change unheard.
    pub(crate) fn of(noted: Noted) -> Option<Self> {
        let (watches, watched, until) = noted.into_parts();
        (watched == Watched::All).then_some(Self { watches, until })
    }

    /// Whether none of it changed, as those that `ears` hear on `shards` say
    /// now.
    pub(crate) async fn remains(&self, (shards, ears): (&impl Shards, &Ears)) -> bool {
        if self.until.is_some_and(|until| shards.now() >= until) {
            return false;
        }
        let watches = self.watches.iter();
        let mut all = watches
            .map(|watch| ears.remains(shards, watch))
            .collect::<FuturesUnordered<_>>();
        while let Some(remains) = all.next().await {
            if !remains {
                return false;
            }
        }
        true
    }
}
