//! The states of its ledger a member tells the others of: which its headers
//! say it applied ([`Attesting`]), those it keeps at checkpoints, and the one
//! it hands whoever lags.
//!
//! It settles on a state once a quorum's word shows that to others
//! (`specs/settle/settle.qnt`): whoever lags takes the blocks after the one
//! before until then.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use crate::checkpoint::{ChunkHash, Height};
use crate::dag::Message;
use crate::replica::{Backlog, Birth, Births, Depot, Ledger, Snapshot, Whole};

mod attesting;
mod lending;

pub use self::attesting::Attesting;
pub use self::lending::Handout;
pub(super) use self::lending::Lending;

/// What shows others the state kept at a height.
pub(super) type Word = (Height, Message);

/// The state a member settled on, for whoever lags to take.
#[derive(Debug, Clone)]
pub(super) struct Offered {
    whole: Arc<Whole>,
    shown: Message,
}

impl Offered {
    /// The state `depot` settled on, if it did, which `shown` shows to
    /// others.
    fn by(depot: &Depot, shown: Message) -> Option<Self> {
        let whole = Arc::new(depot.settled()?.clone());
        Some(Self { whole, shown })
    }

    /// The state.
    pub(super) fn whole(&self) -> &Whole {
        &self.whole
    }

    /// What shows it to others.
    #[cfg(test)]
    pub(super) const fn shown(&self) -> &Message {
        &self.shown
    }
}

/// How many states a member that comes to a checkpoint leaves still to be
/// written. A state takes as long as what changed, but for one that writes
/// every key anew, or that waits for a shard split off, which take the longer
/// the larger the shard is: the member is not to wait for one of those. What it
/// goes by meanwhile it keeps in memory, so it cannot go on so for ever.
const BEHIND: usize = 3;

/// The states of its ledger a member keeps.
#[derive(Debug)]
pub(super) struct Archive {
    depot: Depot,
    /// The one of them the member settled on.
    offered: Option<Offered>,
    /// What shows those to others that it did not settle on yet.
    words: BTreeMap<Height, Message>,
    /// The shards split off that may not be on disk yet: a state after them
    /// is only once they are.
    births: Births,
    /// How many states it leaves still to be written at a checkpoint.
    behind: usize,
}

impl Archive {
    /// The states in `depot`, of which the member settled on the one that
    /// `shown` shows to others, if on any.
    pub(super) fn new(depot: Depot, shown: Option<Message>) -> Self {
        let offered = shown.and_then(|shown| Offered::by(&depot, shown));
        Self {
            depot,
            offered,
            words: BTreeMap::new(),
            births: Births::default(),
            behind: BEHIND,
        }
    }

    /// Has it wait at each checkpoint until the states before are written.
    pub(super) const fn wait(&mut self) {
        self.behind = 0;
    }

    /// Where they are.
    #[cfg(test)]
    pub(super) const fn depot(&mut self) -> &mut Depot {
        &mut self.depot
    }

    /// How far the writing of states is behind.
    pub(super) fn backlog(&self) -> Backlog {
        self.depot.backlog()
    }

    /// The state the member settled on.
    pub(super) const fn offered(&self) -> Option<&Offered> {
        self.offered.as_ref()
    }

    /// The chunk of the name `hash`, if a state it keeps holds it.
    pub(super) fn held(&self, hash: &ChunkHash) -> Option<Vec<u8>> {
        self.depot.held(hash)
    }

    /// Learns `word`, if any came, and settles on the state that shows, if
    /// it is on disk ([`Archive::saved`]).
    ///
    /// # Errors
    ///
    /// As [`Archive::settle`].
    pub(super) fn learn(
        &mut self,
        word: Option<Word>,
        ledger: &mut Ledger,
    ) -> io::Result<Option<Height>> {
        self.words.extend(word);
        self.settle_shown(ledger)
    }

    /// Learns of the states that are written by now, waiting for them only while
    /// too many are not, and settles on the newest it has if it learned what
    /// shows that to others. Returns the height that state was kept at.
    ///
    /// # Errors
    ///
    /// When the state cannot be written, or as [`Archive::settle`].
    pub(super) fn saved(&mut self, ledger: &mut Ledger) -> io::Result<Option<Height>> {
        let mut settled = None;
        while let Some(shelved) = self.depot.written(self.behind)? {
            ledger.shelved(&shelved);
            self.clear(ledger)?;
            settled = self.settle_shown(ledger)?.or(settled);
        }
        Ok(self.settle_shown(ledger)?.or(settled))
    }

    fn settle_shown(&mut self, ledger: &mut Ledger) -> io::Result<Option<Height>> {
        let Some(height) = self.depot.unsettled() else {
            return Ok(None);
        };
        // Those before are of no use anymore.
        self.words = self.words.split_off(&height);
        let Some(shown) = self.words.remove(&height) else {
            return Ok(None);
        };
        self.settle(shown, ledger)?;
        Ok(Some(height))
    }

    /// Settles on the newest state it has, which `shown` shows to others.
    ///
    /// # Errors
    ///
    /// When `shown` cannot be written, or a state before not deleted.
    fn settle(&mut self, shown: Message, ledger: &mut Ledger) -> io::Result<()> {
        self.depot.settle(&written(&shown)?)?;
        self.offered = Offered::by(&self.depot, shown);
        self.clear(ledger)
    }

    /// Has each state from now on wait for `birth`, a shard just split off, and
    /// keeps the files that goes by.
    pub(super) fn bears(&mut self, birth: Birth) {
        self.births.add(birth);
    }

    /// Keeps `snapshot`, the state of the ledger at a checkpoint, behind.
    ///
    /// # Errors
    ///
    /// When it cannot start to be written.
    pub(super) fn keep(&mut self, snapshot: Snapshot) -> io::Result<()> {
        self.depot.keep(snapshot.after(self.births.clone()))
    }

    /// Keeps `snapshot`, the state `ledger` is at, on disk once it returns,
    /// with what `shown` shows it to others by, if there is something.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or a shard split off is not on disk.
    pub(super) fn take(
        &mut self,
        snapshot: Snapshot,
        shown: Option<&Message>,
        ledger: &mut Ledger,
    ) -> io::Result<()> {
        let shown = shown.map(written).transpose()?;
        let snapshot = snapshot.after(self.births.clone());
        self.depot.take(snapshot, shown.as_deref())?;
        while let Some(shelved) = self.depot.written(0)? {
            ledger.shelved(&shelved);
        }
        self.clear(ledger)
    }

    /// Has `ledger` go by the files its keys were written into, once they
    /// are, and more written if they are due.
    ///
    /// # Errors
    ///
    /// When they cannot be written.
    pub(super) fn gather(&mut self, ledger: &mut Ledger) -> io::Result<()> {
        if let Some(gathered) = self.depot.gathered()? {
            ledger.gathered(&gathered)?;
        }
        if !self.depot.is_gathering()
            && let Some(gathering) = ledger.gathering()?
        {
            self.depot.gather(gathering)?;
        }
        Ok(())
    }

    /// Lets go of the files that neither `ledger` nor a state needs anymore:
    /// of none while a shard split off may go by some.
    fn clear(&mut self, ledger: &mut Ledger) -> io::Result<()> {
        if !self.births.are_over() {
            return Ok(());
        }
        ledger.clear(&self.depot.shelves()?)
    }
}

/// `shown` as bytes.
fn written(shown: &Message) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    shown.encode(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::ShardState;

    use super::Archive;
    use crate::checkpoint::ChunkHash;
    use crate::dag::Message;
    use crate::fixture::{Tick, vouchers};
    use crate::replica::{Annals, Depot, Ledger};
    use crate::view::Epoch;

    #[test]
    fn an_archive_tells_of_the_backlog_of_its_depot() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path().join("states")).unwrap();
        let backlog = depot.backlog();
        backlog.tell();
        backlog.tell();
        let archive = Archive::new(depot, None);
        assert!(archive.backlog().apart() > Duration::ZERO);
    }

    #[test]
    fn an_archive_hands_over_the_chunks_of_the_state_it_settled_on() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path().join("states")).unwrap();
        let mut ledger = Ledger::new(ShardState::default());
        ledger = ledger.housed(&depot.keys()).unwrap();
        let _settled = ledger.apply(&Tick::untimed(Vec::new()), &vouchers());
        let mut archive = Archive::new(depot, None);
        let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
        archive.take(snapshot, None, &mut ledger).unwrap();
        assert!(archive.offered().is_none(), "nothing shows it");

        let height = ledger.height();
        let word = (height, Message::Sits(Epoch::FIRST));
        let settled = archive.learn(Some(word), &mut ledger).unwrap();
        assert_eq!(settled, Some(height));
        let whole = archive.offered().unwrap().whole();
        let manifest = whole.manifest(height).unwrap();
        for hash in manifest.chunks() {
            let chunk = archive.held(hash).unwrap();
            assert_eq!(ChunkHash::of(&chunk), *hash);
        }
        assert!(!manifest.chunks().is_empty());
        assert_eq!(archive.held(&ChunkHash::of(b"another")), None);
    }
}
