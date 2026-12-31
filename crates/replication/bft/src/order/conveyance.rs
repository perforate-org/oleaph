//! A handover of keys from one shard to another, which both committees
//! consent to.

use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Handover, Shard, ShardId};
use oleaph_storage::{Command, Deadline, Hand, Passage, Span, TxnId, Way};

use crate::committee::Domain;

/// What a signature on a conveyance is over, after the domain.
const CONVEYANCE: &[u8] = b"oleaph-registry conveyance";

/// The key derivation context of the id of the transaction that makes a
/// conveyance. Fixed forever.
const CONVEYANCE_CONTEXT: &str = "oleaph 2026-12 bft conveyance";

/// A shard, in the epoch its span is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Party {
    shard: ShardId,
    epoch: oleaph_shard::Epoch,
}

impl Party {
    const fn of(shard: &Shard) -> Self {
        Self {
            shard: shard.id(),
            epoch: shard.epoch(),
        }
    }

    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.epoch.get().to_le_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shard: ShardId::new(reader.read()?),
            epoch: oleaph_shard::Epoch::new(reader.read()?),
        })
    }
}

/// A span of keys one shard, the giver, is to hand over to another, the
/// taker, until a moment.
///
/// A quorum of each one's committee consents to it before the registry
/// records it (`specs/convey/convey.qnt`). It names both shards' spans by their epochs, so that a consent given
/// before either changed moves nothing after. The shards make it in one
/// transaction across them, whose id it says, so it is tried once: another
/// try needs a later moment, and new consents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conveyance {
    span: Span,
    giver: Party,
    taker: Party,
    until: Deadline,
}

impl Conveyance {
    /// `span`, which `giver` is to hand over to `taker`, as both are,
    /// preparing no part of it past `until`; or `None` when it cannot, as
    /// [`Shard::hand_over`] says.
    #[must_use]
    pub fn new(span: Span, giver: &Shard, taker: &Shard, until: Deadline) -> Option<Self> {
        let conveyance = Self {
            span,
            giver: Party::of(giver),
            taker: Party::of(taker),
            until,
        };
        conveyance.handover(giver, taker).map(|_| conveyance)
    }

    /// The span that changes hands.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The shard that gives the span away.
    #[must_use]
    pub const fn giver(&self) -> ShardId {
        self.giver.shard
    }

    /// The shard that takes it.
    #[must_use]
    pub const fn taker(&self) -> ShardId {
        self.taker.shard
    }

    /// The last moment either shard prepares its part at.
    #[must_use]
    pub const fn until(&self) -> Deadline {
        self.until
    }

    /// The transaction across the two shards that makes it.
    #[must_use]
    pub fn id(&self) -> TxnId {
        let mut encoded = Vec::new();
        // Writing to a vector does not fail, and a key is shorter than a
        // `u32` counts.
        let _written = self.encode(&mut encoded);
        let mut id = [0; 16];
        blake3::Hasher::new_derive_key(CONVEYANCE_CONTEXT)
            .update(&encoded)
            .finalize_xof()
            .fill(&mut id);
        TxnId::new(u128::from_le_bytes(id))
    }

    /// Whether the transaction `id`, over `span` until `deadline`, is the
    /// one that makes it, given up on in time.
    pub(crate) fn is_made_by(&self, id: TxnId, span: &Span, deadline: Deadline) -> bool {
        id == self.id() && *span == self.span && deadline <= self.until
    }

    /// Which way the span goes for `shard` as it is: `None` when it is
    /// neither the giver nor the taker, or its span changed since.
    #[must_use]
    pub fn way(&self, shard: &Shard) -> Option<Way> {
        let party = Party::of(shard);
        if party == self.giver {
            Some(Way::Give)
        } else {
            (party == self.taker).then_some(Way::Take)
        }
    }

    /// Both shards once the span changed hands; `None` when they are not
    /// the two it names, in the epochs it names, or cannot hand it over.
    #[must_use]
    pub fn handover(&self, giver: &Shard, taker: &Shard) -> Option<Handover> {
        let named = Party::of(giver) == self.giver && Party::of(taker) == self.taker;
        if named {
            giver.hand_over(&self.span, taker)
        } else {
            None
        }
    }

    /// Whether the giver gave the span away, as `giver` is: its span
    /// changed since, which nothing else does while the registry holds the
    /// conveyance open.
    #[must_use]
    pub fn is_given_by(&self, giver: &Shard) -> bool {
        giver.id() == self.giver.shard && giver.epoch() > self.giver.epoch
    }

    /// What a member of either shard's committee, which signs in `domain`,
    /// signs to consent to it.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), CONVEYANCE].concat();
        // As for the id.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the giver and the taker, each its id `u64` and its span's
    /// epoch `u64`, the moment, `u64`, then the span.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.giver.encode(out)?;
        self.taker.encode(out)?;
        out.write_all(&self.until.nanos().to_le_bytes())?;
        self.span.encode(out)
    }

    /// Reads what [`Conveyance::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the span is none.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let giver = Party::decode(reader)?;
        let taker = Party::decode(reader)?;
        let until = Deadline::from_nanos(reader.read()?);
        Ok(Self {
            span: Span::decode(reader)?,
            giver,
            taker,
            until,
        })
    }
}

/// What a shard may hand over to another now, or take: the conveyance the
/// registry it follows holds open, if any.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Passing<'held> {
    conveyance: &'held Conveyance,
    way: Way,
}

impl<'held> Passing<'held> {
    /// As `conveyance` says of `here`, as it is, at the moment `now`.
    pub(crate) fn of(conveyance: &'held Conveyance, here: &Shard, now: Deadline) -> Option<Self> {
        if conveyance.until().has_passed(now) {
            return None;
        }
        let way = conveyance.way(here)?;
        Some(Self { conveyance, way })
    }

    /// Whether `command`, which moves keys between shards, is a step of it:
    /// of its transaction, over its span, going its way, and with no
    /// deadline past the conveyance's.
    pub(crate) fn lets(self, command: &Command) -> bool {
        let passes = |way: Way, passage: &Passage| {
            let (id, span, until) = (passage.id(), passage.span(), passage.deadline());
            way == self.way && self.conveyance.is_made_by(id, span, until)
        };
        match command {
            Command::Hand(Hand::Open(passage)) => passes(Way::Take, passage),
            Command::Hand(Hand::Apart(passage) | Hand::Still(passage)) => {
                passes(Way::Give, passage)
            }
            // Its span and deadline are the passage's it was opened with.
            Command::Hand(Hand::Stage(id, _)) => {
                self.way == Way::Take && *id == self.conveyance.id()
            }
            Command::Prepare(prepare) => prepare.part().hands().is_some_and(|handing| {
                let (id, until) = (prepare.id(), prepare.deadline());
                handing.way() == self.way && self.conveyance.is_made_by(id, handing.span(), until)
            }),
            Command::Kv(_)
            | Command::Txn(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Script(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Mailed(_)
            | Command::Graph(_)
            | Command::Hand(_)
            | Command::Tick
            | _ => false,
        }
    }
}

impl fmt::Display for Conveyance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} from {} at {} to {} at {} until {}",
            self.span,
            self.giver.shard,
            self.giver.epoch,
            self.taker.shard,
            self.taker.epoch,
            self.until
        )
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::{Deadline, End, Span};

    use super::Conveyance;
    use crate::committee::Domain;
    use crate::fixture::{self, DOMAIN};
    use crate::order::Division;

    #[test]
    fn a_consent_to_a_conveyance_is_to_that_one_in_that_domain() {
        let division = Division::new(
            ShardId::new(7),
            oleaph_shard::Epoch::default(),
            "m",
            fixture::committee(),
        );
        let whole = oleaph_shard::Shard::whole(SpaceId::DEFAULT, ShardId::new(7));
        let halves = whole.split(&division.split(ShardId::new(8))).unwrap();
        let until = |millis| {
            let span = Span::new("a", End::Before(b"c".to_vec())).unwrap();
            let until = Deadline::from_millis(millis);
            Conveyance::new(span, halves.left(), halves.right(), until).unwrap()
        };
        let consent = until(9).statement(DOMAIN);
        assert_eq!(consent, until(9).statement(DOMAIN));
        assert_ne!(consent, until(10).statement(DOMAIN), "another moment");
        let elsewhere = Domain::new([3; 32]);
        assert_ne!(consent, until(9).statement(elsewhere), "another domain");
    }
}
