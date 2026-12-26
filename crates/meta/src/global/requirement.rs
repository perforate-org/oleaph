//! What the registry requires of a committee's members, beyond one of
//! each operator: the least a member runs on, how many members may share
//! a region or a data center, and when a member lapses so far that it is
//! to be replaced; and of the shards they keep, how large one grows
//! before its committee splits it, and how long it goes on under the same
//! keys.
//!
//! The meta shard's committee sets the requirements, a quorum of it
//! signing each set, whose serial says more than the one before it, so
//! that an old set is not played again. Until it sets any, the registry
//! requires nothing. A set binds the committees seated after it; those
//! seated before keep their seats until they change.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::num::{NonZeroU16, NonZeroU64};
use std::str::FromStr;
use std::time::Duration;

use oleaph_bft::{Committee, Domain, Rejection, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_shard::Ceiling;

use super::declaration::{Capacity, Declaration};
use super::lapse::Lapses;
use crate::nodes::place::{Label, Place};

/// What a signature on requirements is over, after the domain.
const REQUIREMENTS: &[u8] = b"oleaph-registry requirements";

/// The tag of [`Share::Any`].
const ANY_TAG: u8 = 0;
/// The tag of [`Share::Faults`].
const FAULTS_TAG: u8 = 1;
/// The tag of [`Share::Most`].
const MOST_TAG: u8 = 2;

/// How many members of one committee may share a region, or a data
/// center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Share {
    /// As many as the committee seats.
    Any,
    /// As many as the committee tolerates faults of, so that the loss of
    /// one place leaves a quorum standing; one, where it tolerates none.
    Faults,
    /// At most this many.
    Most(NonZeroU16),
}

impl Share {
    /// Whether `count` members of `committee` may share a place.
    fn allows(self, count: usize, committee: &Committee) -> bool {
        match self {
            Self::Any => true,
            Self::Faults => count <= committee.faults().max(1),
            Self::Most(most) => count <= usize::from(most.get()),
        }
    }

    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Any => out.write_all(&[ANY_TAG]),
            Self::Faults => out.write_all(&[FAULTS_TAG]),
            Self::Most(most) => {
                out.write_all(&[MOST_TAG])?;
                out.write_all(&most.get().to_le_bytes())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ANY_TAG => Ok(Self::Any),
            FAULTS_TAG => Ok(Self::Faults),
            MOST_TAG => NonZeroU16::new(reader.read()?)
                .map(Self::Most)
                .ok_or(DecodeError::Invalid),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// Text that is not a [`Share`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a share is `any`, `faults`, or a count from 1")]
pub struct BadShare;

impl FromStr for Share {
    type Err = BadShare;

    /// Reads what [`Share`]'s `Display` writes.
    fn from_str(text: &str) -> Result<Self, BadShare> {
        match text {
            "any" => Ok(Self::Any),
            "faults" => Ok(Self::Faults),
            _ => text.parse().map(Self::Most).map_err(|_| BadShare),
        }
    }
}

impl fmt::Display for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("any"),
            Self::Faults => f.write_str("faults"),
            Self::Most(most) => write!(f, "{most}"),
        }
    }
}

/// How long a committee goes on before it hands its shard on to the same
/// members under other keys: whole seconds, and no less than one.
///
/// A key read from a disk forges nothing once its epoch ended and a quorum
/// left theirs behind (`specs/tenure`). Whoever is to gather more than `f`
/// keys of one epoch has this long to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Term(NonZeroU64);

impl Term {
    /// A week.
    pub const WEEK: Self = Self(NonZeroU64::MIN.saturating_add(7 * Self::DAY - 1));

    /// The seconds in a minute, an hour and a day.
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * Self::MINUTE;
    const DAY: u64 = 24 * Self::HOUR;

    /// `seconds` seconds.
    #[must_use]
    pub const fn new(seconds: NonZeroU64) -> Self {
        Self(seconds)
    }

    /// How long it is.
    #[must_use]
    pub const fn length(self) -> Duration {
        Duration::from_secs(self.0.get())
    }
}

/// Text that is not a [`Term`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a term is a count from 1 and `s`, `m`, `h` or `d`, such as `7d`")]
pub struct BadTerm;

impl FromStr for Term {
    type Err = BadTerm;

    fn from_str(text: &str) -> Result<Self, BadTerm> {
        let (count, unit) = [
            ('s', 1),
            ('m', Self::MINUTE),
            ('h', Self::HOUR),
            ('d', Self::DAY),
        ]
        .into_iter()
        .find_map(|(name, unit)| Some((text.strip_suffix(name)?, unit)))
        .ok_or(BadTerm)?;
        let seconds = count.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
        seconds.and_then(NonZeroU64::new).map(Self).ok_or(BadTerm)
    }
}

/// How a committee falls short of the [`Requirements`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Shortfall {
    /// A member runs on less than the least.
    #[error("node {0} runs on less than the least required")]
    Underpowered(NodeId),
    /// More members stand in one region than may share it.
    #[error("too many members stand in region {0}")]
    Region(Label),
    /// More members stand in one data center than may share it.
    #[error("too many members stand in {0}")]
    Datacenter(Place),
}

/// What the registry requires of a committee's members, as the meta
/// shard's committee set it in its `serial`th set.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Requirements {
    serial: u64,
    least: Capacity,
    region: Share,
    datacenter: Share,
    lapses: Lapses,
    ceiling: Ceiling,
    term: Term,
}

impl Requirements {
    /// The `serial`th set: members that run on at least `least`, as many
    /// in a region as `region` lets share one and in a data center as
    /// `datacenter` does, replaced once they lapse as `lapses` tells; and
    /// shards split above [`Ceiling::BFT`], whose committees go on for
    /// [`Term::WEEK`] under the same keys.
    #[must_use]
    pub const fn new(
        serial: u64,
        least: Capacity,
        region: Share,
        datacenter: Share,
        lapses: Lapses,
    ) -> Self {
        Self {
            serial,
            least,
            region,
            datacenter,
            lapses,
            ceiling: Ceiling::BFT,
            term: Term::WEEK,
        }
    }

    /// The same, but shards split above `ceiling`.
    #[must_use]
    pub const fn splitting_above(mut self, ceiling: Ceiling) -> Self {
        self.ceiling = ceiling;
        self
    }

    /// The same, but committees go on for `term` under the same keys.
    #[must_use]
    pub const fn renewing_after(mut self, term: Term) -> Self {
        self.term = term;
        self
    }

    /// What the registry requires before the meta shard's committee sets
    /// anything: nothing, and the [default](Lapses::default) lapses.
    #[must_use]
    pub fn none() -> Self {
        Self::new(
            0,
            Capacity::new(0, 0, 0),
            Share::Any,
            Share::Any,
            Lapses::default(),
        )
    }

    /// Which set it is.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The least a member runs on.
    #[must_use]
    pub const fn least(&self) -> Capacity {
        self.least
    }

    /// How many members may share a region.
    #[must_use]
    pub const fn region(&self) -> Share {
        self.region
    }

    /// How many members may share a data center.
    #[must_use]
    pub const fn datacenter(&self) -> Share {
        self.datacenter
    }

    /// When a member is to be replaced.
    #[must_use]
    pub const fn lapses(&self) -> Lapses {
        self.lapses
    }

    /// How large a shard grows before its committee splits it.
    #[must_use]
    pub const fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    /// How long a committee goes on under the same keys.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// What a quorum of the meta shard's committee signs to set it, in
    /// `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), REQUIREMENTS].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Checks that `members`, the nodes `committee` seats with what their
    /// operators declare of them, meet it.
    ///
    /// # Errors
    ///
    /// When they fall short.
    pub(super) fn met<'a>(
        &self,
        committee: &Committee,
        members: impl IntoIterator<Item = (NodeId, &'a Declaration)>,
    ) -> Result<(), Shortfall> {
        let mut regions = BTreeMap::<&Label, usize>::new();
        let mut datacenters = BTreeMap::<&Place, usize>::new();
        for (node, declared) in members {
            if !declared.capacity().meets(self.least) {
                return Err(Shortfall::Underpowered(node));
            }
            let place = declared.place();
            let region = regions.entry(place.region()).or_default();
            *region = region.saturating_add(1);
            if !self.region.allows(*region, committee) {
                return Err(Shortfall::Region(place.region().clone()));
            }
            let datacenter = datacenters.entry(place).or_default();
            *datacenter = datacenter.saturating_add(1);
            if !self.datacenter.allows(*datacenter, committee) {
                return Err(Shortfall::Datacenter(place.clone()));
            }
        }
        Ok(())
    }

    /// Writes the serial, `u64`, the least capacity, the shares of a
    /// region and of a data center, each a tag and, for
    /// [`Share::Most`], a `u16`, then the lapses' margin, least and stop,
    /// each a `u8`, the ceiling's bytes, `u64`, and the term's seconds,
    /// `u64`.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.serial.to_le_bytes())?;
        self.least.encode(out)?;
        self.region.encode(out)?;
        self.datacenter.encode(out)?;
        self.lapses.encode(out)?;
        out.write_all(&self.ceiling.bytes().get().to_le_bytes())?;
        out.write_all(&self.term.0.get().to_le_bytes())
    }

    /// Reads what [`Requirements::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let requirements = Self::new(
            reader.read()?,
            Capacity::decode(reader)?,
            Share::decode(reader)?,
            Share::decode(reader)?,
            Lapses::decode(reader)?,
        );
        let ceiling = NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let term = NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        Ok(requirements
            .splitting_above(Ceiling::new(ceiling))
            .renewing_after(Term(term)))
    }
}

/// [`Requirements`] a quorum of the meta shard's committee of today
/// sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementsCertificate {
    requirements: Requirements,
    by_meta: Signatures,
}

impl RequirementsCertificate {
    /// `requirements`, with `by_meta`, signatures of the meta shard's
    /// committee on [`Requirements::statement`] in its domain.
    #[must_use]
    pub const fn new(requirements: Requirements, by_meta: Signatures) -> Self {
        Self {
            requirements,
            by_meta,
        }
    }

    /// The requirements.
    #[must_use]
    pub const fn requirements(&self) -> &Requirements {
        &self.requirements
    }

    /// Whether it says more than `held`, by its serial.
    pub(super) const fn supersedes(&self, held: &Requirements) -> bool {
        self.requirements.serial > held.serial
    }

    /// The requirements, as the registry records them, if a quorum of
    /// `meta`, the meta shard's committee of today, signed them in its
    /// domain.
    pub(super) fn consented(&self, meta: &Vouchers) -> Result<Vec<u8>, Rejection> {
        self.by_meta.verify(
            meta.committee(),
            &self.requirements.statement(meta.domain()),
        )?;
        let mut bytes = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.requirements.encode(&mut bytes);
        Ok(bytes)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.requirements.encode(out)?;
        self.by_meta.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let requirements = Requirements::decode(reader)?;
        let by_meta = Signatures::decode(reader)?;
        Ok(Self::new(requirements, by_meta))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::{NonZeroU16, NonZeroU64};

    use oleaph_bft::Committee;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_shard::Ceiling;

    use super::{BadShare, BadTerm, Requirements, Share, Shortfall, Term};
    use crate::global::Lapses;
    use crate::global::{Capacity, Declaration, Place};

    /// Node `id`, declared in `datacenter` of `region` with `cores`
    /// cores.
    fn node(id: u8, (region, datacenter): (&str, &str), cores: u16) -> (NodeId, Declaration) {
        let place = Place::new(region.parse().unwrap(), datacenter.parse().unwrap());
        (
            NodeId::new(u64::from(id)),
            Declaration::new(place, Capacity::new(cores, 16, 100)),
        )
    }

    /// How a committee of `members` falls short of `requirements`, if it
    /// does.
    fn short(requirements: &Requirements, members: &[(NodeId, Declaration)]) -> Option<Shortfall> {
        let keys = members
            .iter()
            .map(|(id, _)| {
                let seed = u8::try_from(id.get()).unwrap();
                let key = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]).verifying_key();
                (*id, key)
            })
            .collect::<BTreeMap<_, _>>();
        let committee = Committee::new(keys).unwrap();
        requirements
            .met(
                &committee,
                members.iter().map(|(id, declared)| (*id, declared)),
            )
            .err()
    }

    fn requiring(cores: u16, region: Share, datacenter: Share) -> Requirements {
        Requirements::new(
            1,
            Capacity::new(cores, 16, 100),
            region,
            datacenter,
            Lapses::default(),
        )
    }

    #[test]
    fn a_committee_that_tolerates_no_fault_still_seats_one_a_place() {
        let members = [
            node(1, ("tokyo", "tokyo-1"), 8),
            node(2, ("osaka", "osaka-1"), 8),
        ];
        let faults = requiring(8, Share::Faults, Share::Faults);
        assert_eq!(short(&faults, &members), None);
        let together = [
            node(1, ("tokyo", "tokyo-1"), 8),
            node(2, ("tokyo", "tokyo-2"), 8),
        ];
        assert_eq!(
            short(&faults, &together),
            Some(Shortfall::Region("tokyo".parse().unwrap()))
        );
    }

    #[test]
    fn members_meet_the_least_and_share_places_as_far_as_allowed() {
        let members = [
            node(1, ("tokyo", "tokyo-1"), 8),
            node(2, ("tokyo", "tokyo-1"), 8),
            node(3, ("tokyo", "tokyo-2"), 8),
            node(4, ("osaka", "osaka-1"), 8),
        ];
        let two = Share::Most(NonZeroU16::new(2).unwrap());
        let three = Share::Most(NonZeroU16::new(3).unwrap());
        for (requirements, expected) in [
            (requiring(8, Share::Any, Share::Any), None),
            (requiring(8, three, two), None),
            (
                requiring(9, Share::Any, Share::Any),
                Some(Shortfall::Underpowered(NodeId::new(1))),
            ),
            (
                requiring(8, two, Share::Any),
                Some(Shortfall::Region("tokyo".parse().unwrap())),
            ),
            (
                requiring(8, Share::Any, Share::Faults),
                Some(Shortfall::Datacenter(Place::new(
                    "tokyo".parse().unwrap(),
                    "tokyo-1".parse().unwrap(),
                ))),
            ),
        ] {
            assert_eq!(short(&requirements, &members), expected, "{requirements:?}");
        }
        let capacity = |cores, memory, bandwidth| Capacity::new(cores, memory, bandwidth);
        for least in [capacity(8, 17, 100), capacity(8, 16, 101)] {
            let requirements =
                Requirements::new(1, least, Share::Any, Share::Any, Lapses::default());
            assert_eq!(
                short(&requirements, &members),
                Some(Shortfall::Underpowered(NodeId::new(1))),
                "{least}"
            );
        }
    }

    #[test]
    fn requirements_round_trip_and_refuse_what_is_not_one() {
        let most = Share::Most(NonZeroU16::new(300).unwrap());
        let small = Ceiling::new(NonZeroU64::new(1 << 20).unwrap());
        let brief = Term::new(NonZeroU64::new(90).unwrap());
        let splitting = requiring(8, Share::Faults, most)
            .splitting_above(small)
            .renewing_after(brief);
        assert_eq!(splitting.term(), brief, "its own");
        assert_eq!(Requirements::none().term(), Term::WEEK, "the default");
        assert_eq!(splitting.ceiling(), small, "its own");
        assert_eq!(Requirements::none().ceiling(), Ceiling::BFT, "the default");
        for requirements in [Requirements::none(), splitting] {
            let mut bytes = Vec::new();
            requirements.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Requirements::decode(&mut reader), Ok(requirements));
            assert_eq!(reader.finish(), Ok(()));
        }
        let mut bytes = Vec::new();
        requiring(8, Share::Any, Share::Any)
            .encode(&mut bytes)
            .unwrap();
        let share_at: usize = 8 + 2 + 4 + 4;
        for (at, byte, error) in [
            (share_at, 3, DecodeError::Tag(3)),
            (share_at.checked_add(2).unwrap(), 101, DecodeError::Invalid),
        ] {
            let mut damaged = bytes.clone();
            damaged[at] = byte;
            assert_eq!(Requirements::decode(&mut Reader::new(&damaged)), Err(error));
        }
        let (head, tail) = bytes.split_at(share_at);
        let none = [head, &[2, 0, 0], &tail[1..]].concat();
        assert_eq!(
            Requirements::decode(&mut Reader::new(&none)),
            Err(DecodeError::Invalid),
            "at most none"
        );
        let term_at = bytes.len().checked_sub(8).unwrap();
        let ceiling_at = term_at.checked_sub(8).unwrap();
        for (at, why) in [
            (ceiling_at, "no ceiling of nothing"),
            (term_at, "no term of nothing"),
        ] {
            let mut damaged = bytes.clone();
            damaged[at..at + 8].fill(0);
            assert_eq!(
                Requirements::decode(&mut Reader::new(&damaged)),
                Err(DecodeError::Invalid),
                "{why}"
            );
        }
    }

    #[test]
    fn a_term_is_a_count_and_a_unit() {
        for (text, seconds) in [("1s", 1), ("2m", 120), ("3h", 10_800), ("7d", 604_800)] {
            let term: Term = text.parse().unwrap();
            assert_eq!(term.length().as_secs(), seconds, "{text}");
        }
        assert_eq!("7d".parse(), Ok(Term::WEEK));
        for text in ["", "7", "d", "0d", "-1d", "7w", "213503982334602d"] {
            assert_eq!(text.parse::<Term>(), Err(BadTerm), "{text:?}");
        }
    }

    #[test]
    fn shares_read_as_they_are_written() {
        let most = Share::Most(NonZeroU16::new(2).unwrap());
        assert_eq!(
            [Share::Any, Share::Faults, most].map(|share| share.to_string()),
            ["any", "faults", "2"].map(str::to_owned)
        );
        for share in [Share::Any, Share::Faults, most] {
            assert_eq!(share.to_string().parse(), Ok(share));
        }
        for text in ["", "0", "-1", "Any", "65536"] {
            assert_eq!(text.parse::<Share>(), Err(BadShare), "{text:?}");
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Share;
    use crate::global::lapse::Lapses;

    /// Decoding a share or lapses never panics, and what decodes encodes
    /// back to the bytes it was read from.
    #[kani::proof]
    fn shares_and_lapses_decode_totally_and_roundtrip() {
        let buf: [u8; 3] = kani::any();
        let mut reader = Reader::new(&buf);
        if let Ok(share) = Share::decode(&mut reader) {
            let mut out = Vec::new();
            let _written = share.encode(&mut out);
            assert_eq!(out.as_slice(), buf.get(..out.len()).unwrap_or_default());
        }
        let mut reader = Reader::new(&buf);
        if let Ok(lapses) = Lapses::decode(&mut reader) {
            let mut out = Vec::new();
            let _written = lapses.encode(&mut out);
            assert_eq!(out.as_slice(), &buf[..]);
        }
    }
}
