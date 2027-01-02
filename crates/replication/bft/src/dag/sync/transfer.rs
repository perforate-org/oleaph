//! Bringing up a member that lacks blocks the others let go: it takes
//! the state the shard kept at a checkpoint, and starts again there.
//!
//! A member remembers what each ledger it applied says of the shard
//! ([`Outline`]) until a quorum's word for that ledger comes
//! ([`Certificate`]). The two together ([`Stated`]) show which state
//! the shard kept last before it, to one that trusts the committee
//! alone: the member shows them to one that is behind, once it holds
//! that state whole. The word of fewer would not do: the one behind may
//! not know that the committee's epoch ended, and up to twice as many as
//! may lie can have lost their keys of that since (`specs/tenure`). The
//! state an epoch ended with is named by how that ended ([`Succession`]).
//!
//! The one behind checks them, then takes the state in its parts
//! ([`Catchup`]), each checked against the one before: the manifest
//! against the root the outline names, the chunks against the manifest,
//! and the keys against the root of the tree over them, which it names.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use self::catchup::Catchup;
use self::spare::Spare;
use super::Message;
use crate::checkpoint::{ChunkHash, Height, Manifest, Milestone, Succession};
use crate::committee::Vouchers;
use crate::dag::{Certificate, Weight};
use crate::replica::{Haul, Outline, Owns, Spool, Summary};
use crate::view::Epoch;

mod catchup;
mod spare;

/// A quorum's word for a ledger, with what that ledger says of the
/// shard: together they show which state the shard kept last before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stated {
    certificate: Certificate,
    outline: Outline,
}

impl Stated {
    /// `certificate` with `outline`, what the ledger it certifies says.
    #[must_use]
    pub const fn new(certificate: Certificate, outline: Outline) -> Self {
        Self {
            certificate,
            outline,
        }
    }

    /// The state it says the shard kept last, if that is after
    /// `after`, the outline is of the ledger the certificate names, and
    /// the certificate is the word of a quorum of `vouchers`
    /// ([`Certificate::verify`]): the signatures are checked last.
    #[must_use]
    pub fn kept(&self, vouchers: &Vouchers, after: Height) -> Option<Milestone> {
        let kept = self.claimed().filter(|kept| kept.height() > after)?;
        let vouched = self.certificate.verify(vouchers, Weight::Quorum);
        vouched.is_ok().then_some(kept)
    }

    /// The state it says the shard kept last, if the outline is of the
    /// ledger the certificate names: nothing checked the certificate.
    fn claimed(&self) -> Option<Milestone> {
        let root = self.certificate.applied().root();
        Some(self.outline.state(root).ok()?.kept())
    }

    /// Writes the certificate, then the outline.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.certificate.encode(out)?;
        self.outline.encode(out)
    }

    /// Reads what [`Stated::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Certificate::decode`] and [`Outline::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let certificate = Certificate::decode(reader)?;
        let outline = Outline::decode(reader)?;
        Ok(Self {
            certificate,
            outline,
        })
    }
}

/// How many ledgers a member remembers the outlines of at most while it
/// waits for the committee's word for one: the oldest go first.
const SAID: usize = 1024;

/// The file in which what a member takes of a state waits.
const TAKING: &str = "taking";

/// How many states a member that stopped as it took one settles on before it
/// forgets what it took: it may come to some with the blocks it had.
const FEW: u32 = 8;

/// A committee on whose word a member takes a state: its own, or that of
/// a later epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::dag) struct Namer {
    vouchers: Vouchers,
    /// Who may hold the state, but the one that takes it: its members, and
    /// those that closed the epoch before.
    others: Vec<NodeId>,
}

impl Namer {
    /// The committee of `vouchers`, for the member `node`.
    pub(in crate::dag) fn new(vouchers: Vouchers, node: NodeId) -> Self {
        let others = vouchers.committee().members();
        let others = others.filter(|other| other.ne(&node)).collect();
        Self { vouchers, others }
    }

    /// The committee of `vouchers`, which decides the epoch `succession`
    /// starts, for the member `node`. Those that closed the epoch before
    /// hold the state it ended with, also where that committee leaves them
    /// out; its own members may all lack it yet.
    pub(in crate::dag) fn after(succession: &Succession, vouchers: Vouchers, node: NodeId) -> Self {
        let next = Self::new(vouchers, node);
        let closers = succession.closers().filter(|closer| *closer != node);
        let others: BTreeSet<NodeId> = closers.chain(next.others).collect();
        Self {
            others: others.into_iter().collect(),
            vouchers: next.vouchers,
        }
    }
}

/// On whose word a member takes a state, and what showed it.
#[derive(Debug)]
struct Named {
    by: Namer,
    shown: Message,
}

/// A state a member took.
#[derive(Debug)]
pub(in crate::dag) struct Taken {
    state: Milestone,
    haul: Haul,
    named: Named,
    beats: u32,
}

impl Taken {
    /// When the shard kept it.
    pub(in crate::dag) const fn state(&self) -> Milestone {
        self.state
    }

    /// What it is made of.
    pub(in crate::dag) const fn haul(&self) -> &Haul {
        &self.haul
    }

    /// How many beats the member took it for.
    pub(in crate::dag) const fn beats(&self) -> u32 {
        self.beats
    }

    /// The epoch whose committee holds it.
    pub(in crate::dag) const fn epoch(&self) -> Epoch {
        self.named.by.vouchers.epoch()
    }

    /// What shows it to one that is behind.
    pub(in crate::dag) const fn shown(&self) -> &Message {
        &self.named.shown
    }
}

/// What a member shows one that is behind, and what it takes of a state
/// when it is behind itself.
#[derive(Debug, Default)]
pub(in crate::dag) struct Transfer {
    /// What each ledger it applied says of the shard, by height, until
    /// a quorum's word for that one or a later one comes.
    said: BTreeMap<Height, Outline>,
    /// A quorum's word for a ledger and what that ledger says of
    /// the shard, by the height of the state it says was kept last.
    shown: BTreeMap<Height, Stated>,
    /// The state it takes from the others, with the committee that
    /// named it.
    taking: Option<Catchup<Named>>,
    /// The file in which what it takes waits until all of it is there: in
    /// memory if there is none.
    waits: Option<PathBuf>,
    /// How many states the member settled on since it began to take one.
    settled: u32,
    /// For how many beats it takes states, this one and those it let go for
    /// it.
    beats: u32,
}

impl Transfer {
    /// One that has what it takes of states wait in a file in the directory
    /// `dir`: what it took before it stopped is there.
    pub(in crate::dag) fn new(dir: &Path) -> Self {
        Self {
            waits: Some(dir.join(TAKING)),
            ..Self::default()
        }
    }

    /// The same, as it was before it heard anything.
    pub(in crate::dag) fn afresh(&mut self) -> Self {
        Self {
            waits: self.waits.take(),
            ..Self::default()
        }
    }

    /// Notes what the ledger the member applied at `height` says of
    /// the shard.
    pub(in crate::dag) fn applied(&mut self, height: Height, outline: Outline) {
        let _before = self.said.insert(height, outline);
        if self.said.len() > SAID {
            let _oldest = self.said.pop_first();
        }
    }

    /// Notes a quorum's word for a ledger: with what that ledger
    /// says of the shard, if the member applied it, it shows the state
    /// kept last before it.
    pub(in crate::dag) fn certified(&mut self, certificate: &Certificate) {
        let applied = certificate.applied();
        self.said = self.said.split_off(&applied.height());
        let Some(outline) = self.said.remove(&applied.height()) else {
            return;
        };
        let Ok(kept) = outline.state(applied.root()).map(Summary::kept) else {
            return;
        };
        let _first = self
            .shown
            .entry(kept.height())
            .or_insert_with(|| Stated::new(certificate.clone(), outline));
    }

    /// What shows one that is behind the state kept at `written`, if a
    /// quorum's word for that came: nothing shows an earlier one from now
    /// on.
    pub(in crate::dag) fn shows(&mut self, written: Height) -> Option<Message> {
        self.shown = self.shown.split_off(&written);
        let stated = self.shown.get(&written)?;
        Some(Message::State(Box::new(stated.clone())))
    }

    /// Starts taking the state that the epoch before that of `next` ended
    /// with, as `succession`, which the member checked, has it: unless that
    /// is no further than its ledger, at `own`, or than one it takes
    /// already. Returns what to ask for first.
    pub(in crate::dag) fn follow(
        &mut self,
        next: Namer,
        succession: &Succession,
        (own, own_keys): (Height, &impl Owns),
    ) -> Vec<(NodeId, Message)> {
        if succession.state().height() <= self.reaches(own) {
            return Vec::new();
        }
        let shown = Message::Succeeded(Box::new(succession.clone()));
        self.begin(Named { by: next, shown }, succession.state());
        self.asks(own_keys)
    }

    /// How far the state it takes brings a member whose ledger is at `own`.
    fn reaches(&self, own: Height) -> Height {
        self.taking().map_or(own, |taking| taking.max(own))
    }

    /// Takes `state` from now on, which `named` names, and no other.
    fn begin(&mut self, named: Named, state: Milestone) {
        self.settled = 0;
        let spare = self.taking.take().map(Catchup::into_spare);
        let spare = spare.unwrap_or_else(|| {
            let spool = self.waits.clone().map(Spool::new);
            Spare::new(spool.unwrap_or_default())
        });
        self.taking = Some(Catchup::new(named, state, spare));
    }

    /// Starts taking the state `stated` says the shard kept last, if
    /// it is the word of the committee of `vouchers`, the state is
    /// after the height the member applied, `own`, and after the one it
    /// takes already, which it goes on with as long as that comes. Says
    /// whether it did.
    fn shown(&mut self, namers: &[Namer], stated: &Stated, own: Height) -> bool {
        let passed = self.taking.as_ref().map_or(own, Catchup::passes);
        let after = own.max(passed);
        let words = namers.iter().map(|namer| (namer, &namer.vouchers));
        let mut kept =
            words.filter_map(|(namer, vouchers)| Some((namer, stated.kept(vouchers, after)?)));
        let Some((by, state)) = kept.next() else {
            return false;
        };
        let shown = Message::State(Box::new(stated.clone()));
        let by = by.clone();
        let taking = self.taking.as_mut();
        if taking.is_some_and(|taking| taking.outlasts(state.height())) {
            return false;
        }
        self.begin(Named { by, shown }, state);
        true
    }

    /// The height of the state it takes.
    fn taking(&self) -> Option<Height> {
        self.taking.as_ref().map(Catchup::height)
    }

    /// Forgets what it asked for of the state it takes, so that it asks
    /// again: the answers may have been lost.
    fn again(&mut self) {
        if let Some(taking) = self.taking.as_mut() {
            taking.again();
        }
    }

    /// What to ask the others of the committee that named the state it
    /// takes for next, each in turn: its own keys its ledger has, as
    /// `own_keys` says.
    fn asks(&mut self, own_keys: &impl Owns) -> Vec<(NodeId, Message)> {
        let Some(taking) = self.taking.as_mut() else {
            return Vec::new();
        };
        let height = taking.height();
        let others = taking.certificate().by.others.clone();
        let asks = taking.asks(&others, own_keys).into_iter();
        asks.map(|(other, part)| (other, Message::Part(height, part)))
            .collect()
    }

    /// Takes in `manifest` of the state kept at `height`, if it is of
    /// the state it takes, and the chunks of it that `held` has, which
    /// the member's own states hold.
    fn manifest(
        &mut self,
        height: Height,
        manifest: Manifest,
        held: impl Fn(&ChunkHash) -> Option<Vec<u8>>,
    ) {
        let Some(taking) = self.taking.as_mut() else {
            return;
        };
        if !taking.manifest(height, manifest) {
            return;
        }
        let found = taking.lacking();
        let found = found.filter_map(|(index, hash)| Some((index, held(&hash)?)));
        for (index, bytes) in found.collect::<Vec<_>>() {
            let _named = taking.chunk(height, index, bytes);
        }
    }

    /// Takes in `bytes`, if they are chunk `index` of the state it
    /// takes, kept at `height`.
    fn chunk(&mut self, height: Height, index: u32, bytes: Vec<u8>) {
        if let Some(taking) = self.taking.as_mut() {
            let _named = taking.chunk(height, index, bytes);
        }
    }

    /// Takes in what `heard` brings of a state to take, a member whose
    /// ledger is at `own` and that takes the word of `namers`, the
    /// first of them first, and returns what to ask for next: a state
    /// to take, further than its own, its manifest, a chunk, or some of its
    /// keys. The chunks its own states hold, `held` has; the keys its
    /// ledger does, `own_keys` says.
    pub(in crate::dag) fn hear(
        &mut self,
        heard: Message,
        (own, namers): (Height, &[Namer]),
        (held, own_keys): (impl Fn(&ChunkHash) -> Option<Vec<u8>>, &impl Owns),
    ) -> Vec<(NodeId, Message)> {
        match heard {
            Message::State(stated) => {
                if !self.shown(namers, &stated, own) {
                    return Vec::new();
                }
            }
            Message::Manifest(height, manifest) => self.manifest(height, manifest, held),
            Message::Chunk(height, index, bytes) => self.chunk(height, index, bytes),
            Message::Portions(height, way, portions) => {
                if let Some(taking) = self.taking.as_mut() {
                    let _named = taking.portions((height, way), portions, own_keys);
                }
            }
            Message::Blocks(_)
            | Message::Section(_)
            | Message::Lean(_)
            | Message::Want(_)
            | Message::Round(..)
            | Message::All(_)
            | Message::Holds(..)
            | Message::More(..)
            | Message::Parcel(_)
            | Message::Need(_)
            | Message::Part(..)
            | Message::Sits(_)
            | Message::Asks(..)
            | Message::Stays(_)
            | Message::Post(_)
            | Message::Talk(_)
            | Message::Succeeded(_)
            | Message::Awaits => {}
        }
        self.asks(own_keys)
    }

    /// Notes that the member's own blocks brought its ledger to `own`: it
    /// takes no state that is no further.
    pub(in crate::dag) fn reached(&mut self, own: Height) {
        if self.taking().is_some_and(|taking| taking <= own) {
            self.taking = None;
            self.beats = 0;
        }
    }

    /// Notes that the member settled on a state: once its own blocks brought it
    /// to a few, it has no use for what it took of another.
    pub(in crate::dag) fn settled(&mut self) {
        self.settled = self.settled.saturating_add(1);
        if self.settled == FEW {
            self.clear();
        }
    }

    /// Forgets what it took, unless it takes more.
    pub(in crate::dag) fn clear(&self) {
        let waits = self.waits.clone().filter(|_| self.taking.is_none());
        if let Some(path) = waits {
            Spool::new(path).clear();
        }
    }

    /// What to ask for again of the state it takes, a beat after it
    /// asked: its ledger has the keys that `own_keys` says.
    pub(in crate::dag) fn beat(&mut self, own_keys: &impl Owns) -> Vec<(NodeId, Message)> {
        if self.taking.is_some() {
            self.beats = self.beats.saturating_add(1);
        }
        self.again();
        self.asks(own_keys)
    }

    /// The state it took, once it has every part. The keys it was to take
    /// from its own ledger that ledger still holds, as `own_keys` says, or
    /// it lacks them.
    pub(in crate::dag) fn taken(&mut self, own_keys: &impl Owns) -> Option<Taken> {
        let taking = self.taking.take()?;
        let state = taking.state();
        match taking.finish(own_keys) {
            Ok((named, haul)) => Some(Taken {
                state,
                haul,
                named,
                beats: std::mem::take(&mut self.beats),
            }),
            Err(taking) => {
                self.taking = Some(*taking);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use oleaph_crypto::merkle::{Digest, Twig};
    use oleaph_shard::ShardState;

    use oleaph_consensus::NodeId;

    use super::Spare;
    use super::{Catchup, FEW, Named, Namer, Path, SAID, TAKING, Transfer};
    use crate::checkpoint::{ChunkHash, Height, Interval, Manifest, Milestone};
    use crate::dag::{Applied, Certificate, Message, Stated};
    use crate::fixture::Tick;
    use crate::fixture::vouchers;
    use crate::replica::Annals;
    use crate::replica::{Ledger, Outline};

    /// What a ledger that keeps its state every other height says of
    /// the shard at each of its first `heights`, with its root there.
    fn said(heights: u8) -> Vec<(Applied, Outline)> {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        let mut said = Vec::new();
        for _ in 0..heights {
            let _settled = ledger.apply(&Tick::untimed(Vec::new()), &vouchers());
            if ledger.falls() {
                let _kept = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
            }
            let applied = Applied::new(ledger.height(), ledger.attested());
            said.push((applied, ledger.outline()));
        }
        said
    }

    /// The committee's word for `applied`, as far as one that does not
    /// check it can tell.
    fn word(applied: Applied) -> Certificate {
        Certificate::of(applied, &[])
    }

    #[test]
    fn one_that_hears_afresh_has_states_wait_where_they_did() {
        let mut transfer = Transfer::new("waiting".as_ref());
        let (applied, outline) = said(1).remove(0);
        transfer.applied(applied.height(), outline);
        let again = transfer.afresh();
        assert_eq!(again.waits, Some(Path::new("waiting").join(TAKING)));
        assert!(again.said.is_empty(), "nothing yet");
    }

    #[test]
    fn the_word_for_a_ledger_it_applied_shows_the_state_kept_before() {
        let said = said(7);
        let mut transfer = Transfer::default();
        for (applied, outline) in &said {
            transfer.applied(applied.height(), outline.clone());
        }
        // The ledger at five says the state at four was kept last.
        let (fifth, outline) = said[4].clone();
        let another = Applied::new(fifth.height(), Digest::new([9; 32]));
        transfer.certified(&word(another));
        assert_eq!(transfer.shows(Height::new(4)), None, "not its ledger");
        transfer.applied(fifth.height(), outline.clone());
        transfer.certified(&word(fifth));
        // The word for an earlier ledger comes late: it kept none of
        // what that one says.
        transfer.certified(&word(said[2].0));
        assert_eq!(transfer.shows(Height::new(2)), None);
        // A later ledger that says the same shows the state no better.
        transfer.certified(&word(said[5].0));
        let shown = Message::State(Box::new(Stated::new(word(fifth), outline)));
        assert_eq!(transfer.shows(Height::new(4)), Some(shown));
        // The state at six, once the member holds it whole, and that at
        // four no more.
        transfer.certified(&word(said[6].0));
        assert!(transfer.shows(Height::new(6)).is_some());
        assert_eq!(transfer.shows(Height::new(4)), None, "let go");
        assert!(transfer.shows(Height::new(6)).is_some(), "still");
    }

    #[test]
    fn it_remembers_what_only_so_many_ledgers_say() {
        let said = said(3);
        let (third, outline) = said[2].clone();
        let mut transfer = Transfer::default();
        transfer.applied(third.height(), outline.clone());
        for later in 0..u64::try_from(SAID).unwrap() - 1 {
            transfer.applied(Height::new(later + 10), outline.clone());
        }
        let mut full = Transfer::default();
        std::mem::swap(&mut full, &mut transfer);
        full.certified(&word(third));
        assert!(full.shows(Height::new(2)).is_some(), "as many it holds");
        transfer.applied(third.height(), outline.clone());
        for later in 0..u64::try_from(SAID).unwrap() {
            transfer.applied(Height::new(later + 10), outline.clone());
        }
        transfer.certified(&word(third));
        assert_eq!(transfer.shows(Height::new(2)), None, "the oldest went");
    }

    #[test]
    fn what_it_took_goes_once_its_own_blocks_brought_it_to_a_few_states() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(TAKING);
        let has_some = || std::fs::write(&path, b"some").unwrap();
        has_some();
        let mut transfer = Transfer::new(dir.path());
        for _ in 1..FEW {
            transfer.settled();
            assert!(path.exists(), "it may lag again");
        }
        transfer.settled();
        assert!(!path.exists());
        // Another state that it takes may have put some there.
        has_some();
        let by = Namer {
            vouchers: vouchers(),
            others: Vec::new(),
        };
        let shown = Message::Awaits;
        let keys = Twig::root(&[]).unwrap();
        let manifest = Manifest::over([b"chunk".as_slice()], Vec::new(), keys);
        let state = Milestone::new(Height::new(9), manifest.root());
        transfer.begin(Named { by, shown }, state);
        for _ in 0..=FEW {
            transfer.settled();
        }
        assert!(path.exists(), "it takes that");
        transfer.reached(Height::new(9));
        transfer.clear();
        assert!(!path.exists());
    }

    #[test]
    fn it_asks_for_no_chunk_its_own_states_hold() {
        let chunks: Vec<Vec<u8>> = (0_u8..5).map(|chunk| vec![chunk; 100]).collect();
        let keys = Twig::root(&[]).unwrap();
        let manifest = Manifest::over(chunks.iter().map(Vec::as_slice), Vec::new(), keys);
        let height = Height::new(9);
        let state = Milestone::new(height, manifest.root());
        let others = [NodeId::new(2)];
        let take = |held: &[Vec<u8>]| {
            let by = Namer {
                vouchers: vouchers(),
                others: others.to_vec(),
            };
            let shown = Message::Awaits;
            let taking = Some(Catchup::new(Named { by, shown }, state, Spare::default()));
            let mut transfer = Transfer {
                taking,
                ..Transfer::default()
            };
            let heard = Message::Manifest(height, manifest.clone());
            let chunk = |hash: &ChunkHash| {
                let held = held.iter().find(|bytes| ChunkHash::of(bytes) == *hash);
                held.cloned()
            };
            for _ in 0..2 {
                let _asks = transfer.beat(&|_: &Twig| false);
            }
            let asks = transfer.hear(heard, (Height::ZERO, &[]), (chunk, &|_: &Twig| false));
            let taken = transfer.taken(&|_: &Twig| false);
            if let Some(taken) = &taken {
                assert_eq!((taken.beats(), transfer.beats), (2, 0));
            }
            transfer.reached(height);
            assert_eq!(transfer.beats, 0, "it takes none any more");
            (asks.len(), taken.is_some())
        };
        assert_eq!(take(&[]), (5, false), "it asks for each");
        assert_eq!(take(&chunks[1..]), (1, false), "for the one it lacks");
        assert_eq!(take(&chunks), (0, true), "for none, and has the state");
    }
}
