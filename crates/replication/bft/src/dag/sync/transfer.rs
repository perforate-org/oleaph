//! Bringing up a member that lacks blocks the others let go: it takes
//! the state the shard kept at a checkpoint, and starts again there.
//!
//! A member remembers what each ledger it applied says of the shard
//! ([`Outline`]) until the committee's word for that ledger comes
//! ([`Certificate`]). The two together ([`Stated`]) show which state
//! the shard kept last before it, to one that trusts the committee
//! alone: the member shows them to one that is behind, once it holds
//! that state whole.
//!
//! The one behind checks them, then takes the state in its parts
//! ([`Catchup`]), each checked against the one before: the manifest
//! against the root the outline names, the chunks against the manifest,
//! and the keys against the root of the tree over them, which it names.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Twig;

use self::catchup::Catchup;
use super::Message;
use crate::checkpoint::{ChunkHash, Height, Manifest, Milestone};
use crate::committee::{ChangeCertificate, Vouchers};
use crate::dag::Certificate;
use crate::replica::{Haul, Outline, Summary};

mod catchup;

/// The committee's word for a ledger, with what that ledger says of the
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
    /// the certificate is the word of the committee of `vouchers`
    /// ([`Certificate::verify`]): the signatures are checked last.
    #[must_use]
    pub fn kept(&self, vouchers: &Vouchers, after: Height) -> Option<Milestone> {
        let kept = self.claimed().filter(|kept| kept.height() > after)?;
        let vouched = self
            .certificate
            .verify(vouchers.committee(), vouchers.domain());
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

/// A committee on whose word a member takes a state: its own, or the
/// one a change seats after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::dag) struct Namer {
    /// The change that seats the committee, if it is not the member's
    /// own.
    change: Option<ChangeCertificate>,
    vouchers: Vouchers,
    /// Its members, the one that takes the state apart: they hold it.
    others: Vec<NodeId>,
}

impl Namer {
    /// The committee of `vouchers`, which `change` seats if it is not
    /// the member's own, and whose members beside that one are
    /// `others`.
    pub(in crate::dag) const fn new(
        change: Option<ChangeCertificate>,
        vouchers: Vouchers,
        others: Vec<NodeId>,
    ) -> Self {
        Self {
            change,
            vouchers,
            others,
        }
    }
}

/// A state a member took: where it was kept, the state, and
/// the change that seats the committee that named it, if that is not
/// the member's own.
pub(in crate::dag) type Taken = (Milestone, Haul, Option<ChangeCertificate>);

/// What a member shows one that is behind, and what it takes of a state
/// when it is behind itself.
#[derive(Debug, Default)]
pub(in crate::dag) struct Transfer {
    /// What each ledger it applied says of the shard, by height, until
    /// the committee's word for that one or a later one comes.
    said: BTreeMap<Height, Outline>,
    /// The committee's word for a ledger and what that ledger says of
    /// the shard, by the height of the state it says was kept last.
    shown: BTreeMap<Height, Stated>,
    /// The state it takes from the others, with the committee that
    /// named it.
    taking: Option<Catchup<Namer>>,
}

impl Transfer {
    /// Notes what the ledger the member applied at `height` says of
    /// the shard.
    pub(in crate::dag) fn applied(&mut self, height: Height, outline: Outline) {
        let _before = self.said.insert(height, outline);
        if self.said.len() > SAID {
            let _oldest = self.said.pop_first();
        }
    }

    /// Notes the committee's word for a ledger: with what that ledger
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

    /// What shows one that is behind the state kept at `written`, the
    /// last the member holds whole: nothing shows an earlier one from
    /// now on.
    pub(in crate::dag) fn shows(&mut self, written: Height) -> Option<Message> {
        self.shown = self.shown.split_off(&written);
        let stated = self.shown.get(&written)?;
        Some(Message::State(Box::new(stated.clone())))
    }

    /// Starts taking the state `stated` says the shard kept last, if
    /// it is the word of the committee of `vouchers`, the state is
    /// after the height the member applied, `own`, and after the one it
    /// takes already. Says whether it did.
    fn shown(&mut self, namers: &[Namer], stated: &Stated, own: Height) -> bool {
        let taken = self.taking.as_ref().map_or(own, Catchup::height).max(own);
        let words = namers.iter().map(|namer| (namer, &namer.vouchers));
        let mut kept =
            words.filter_map(|(namer, vouchers)| Some((namer, stated.kept(vouchers, taken)?)));
        let Some((by, state)) = kept.next() else {
            return false;
        };
        let spare = self.taking.take().map(Catchup::into_spare);
        self.taking = Some(Catchup::new(by.clone(), state, spare.unwrap_or_default()));
        true
    }

    /// The height of the state it takes.
    fn taking(&self) -> Option<Height> {
        self.taking.as_ref().map(Catchup::height)
    }

    /// Stops taking a state: the member's own blocks brought it as far.
    fn stop(&mut self) {
        self.taking = None;
    }

    /// Forgets what it asked for of the state it takes, so that it asks
    /// again: the answers may have been lost.
    fn again(&mut self) {
        if let Some(taking) = self.taking.as_mut() {
            taking.again();
        }
    }

    /// What to ask the others of the committee that named the state it
    /// takes for next, each in turn.
    fn asks(&mut self) -> Vec<(NodeId, Message)> {
        let Some(taking) = self.taking.as_mut() else {
            return Vec::new();
        };
        let height = taking.height();
        let others = taking.certificate().others.clone();
        let asks = taking.asks(&others).into_iter();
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
        (held, own_keys): (
            impl Fn(&ChunkHash) -> Option<Vec<u8>>,
            impl Fn(&Twig) -> bool,
        ),
    ) -> Vec<(NodeId, Message)> {
        match heard {
            Message::State(stated) => {
                if !self.shown(namers, &stated, own) {
                    return Vec::new();
                }
            }
            Message::Manifest(height, manifest) => self.manifest(height, manifest, held),
            Message::Chunk(height, index, bytes) => self.chunk(height, index, bytes),
            Message::Twigs(height, way, twigs) => {
                if let Some(taking) = self.taking.as_mut() {
                    let _named = taking.twigs((height, way), twigs, own_keys);
                }
            }
            Message::Leaves(height, way, leaves) => {
                if let Some(taking) = self.taking.as_mut() {
                    let _named = taking.leaves((height, way), leaves);
                }
            }
            Message::Blocks(_)
            | Message::Want(_)
            | Message::Round(..)
            | Message::All(_)
            | Message::Holds(_)
            | Message::Parcel(_)
            | Message::Need(_)
            | Message::Part(..)
            | Message::Sits(_)
            | Message::Succeeded(_)
            | Message::Awaits => {}
        }
        self.asks()
    }

    /// What to ask for again of the state it takes, a beat after it
    /// asked: nothing once the member's own blocks brought its ledger,
    /// at `own`, as far as that state.
    pub(in crate::dag) fn beat(&mut self, own: Height) -> Vec<(NodeId, Message)> {
        if self.taking().is_some_and(|taking| taking <= own) {
            self.stop();
        }
        self.again();
        self.asks()
    }

    /// The state it took, once it has every part: where it was kept,
    /// the state, and the change that seats the committee that
    /// named it, if that is not the member's own. The keys it was to take
    /// from its own ledger that ledger still holds, as `own_keys` says, or
    /// it lacks them.
    pub(in crate::dag) fn taken(&mut self, own_keys: impl Fn(&Twig) -> bool) -> Option<Taken> {
        let taking = self.taking.take()?;
        let state = taking.state();
        match taking.finish(own_keys) {
            Ok((namer, haul)) => Some((state, haul, namer.change)),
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

    use super::catchup::Spare;
    use super::{Catchup, Namer, SAID, Transfer};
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
    fn it_asks_for_no_chunk_its_own_states_hold() {
        let chunks: Vec<Vec<u8>> = (0_u8..5).map(|chunk| vec![chunk; 100]).collect();
        let keys = Twig::root(&[]).unwrap();
        let manifest = Manifest::over(chunks.iter().map(Vec::as_slice), keys);
        let height = Height::new(9);
        let state = Milestone::new(height, manifest.root());
        let others = [NodeId::new(2)];
        let take = |held: &[Vec<u8>]| {
            let namer = Namer::new(None, vouchers(), others.to_vec());
            let taking = Some(Catchup::new(namer, state, Spare::new()));
            let mut transfer = Transfer {
                taking,
                ..Transfer::default()
            };
            let heard = Message::Manifest(height, manifest.clone());
            let chunk = |hash: &ChunkHash| {
                let held = held.iter().find(|bytes| ChunkHash::of(bytes) == *hash);
                held.cloned()
            };
            let asks = transfer.hear(heard, (Height::ZERO, &[]), (chunk, |_: &Twig| false));
            (asks.len(), transfer.taken(|_| false).is_some())
        };
        assert_eq!(take(&[]), (5, false), "it asks for each");
        assert_eq!(take(&chunks[1..]), (1, false), "for the one it lacks");
        assert_eq!(take(&chunks), (0, true), "for none, and has the state");
    }
}
