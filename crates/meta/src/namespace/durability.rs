//! How durably a namespace's replicas keep the writes they acknowledge,
//! which the operator sets for each namespace and may change at any time.
//!
//! The meta shard records it apart from the namespace, under
//! `durability/<id u32 BE>`, and only when it is not [`Durability::Sync`]:
//! a namespace without a record, the default among them, syncs each
//! write. Each node keeps the replicas it holds as their namespace's
//! record says.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::NamespaceId;

/// The prefix of every durability's key.
pub(crate) const DURABILITIES: &[u8] = b"durability/";
/// The first key after every durability's.
pub(crate) const DURABILITIES_END: &[u8] = b"durability0";

/// How durably the replicas of a namespace keep a write before they
/// acknowledge it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Durability {
    /// Each replica syncs a write to disk before it acknowledges it: a
    /// write that returned survives any crash of fewer than a quorum.
    #[default]
    Sync,
    /// Each replica syncs the writes it acknowledged at most this long
    /// after: a crash or a power loss of a quorum within it loses them, as
    /// a replica may hold them in its process until then. Only a crash
    /// fault tolerant namespace may be kept so.
    Interval(Period),
    /// As [`Durability::Interval`], and the leader answers a write as soon
    /// as its own log holds it, before the others do, when the shard as
    /// it applied it tells already that the write applies: a crash of the
    /// leader before the others hold the write loses it too. A read waits for the writes the leader
    /// answered so to commit. Only a crash fault tolerant namespace may
    /// be kept so.
    Leader(Period),
    /// As [`Durability::Sync`], and a write that only sets or removes
    /// keys, none of them for a while, takes one round trip where the
    /// others take two: the client sends it to the leader and to every
    /// other voter at once, and it is done once the leader holds it and a
    /// superquorum of voters recorded it. Writes of one key from several
    /// clients at once may each go the slow way. Only a crash fault
    /// tolerant namespace may be kept so; across regions, keep it on five
    /// replicas, of which four make the superquorum where three would of
    /// three.
    Fast,
}

/// How long a replica may hold acknowledged writes before it syncs them:
/// one millisecond at least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Period(Duration);

impl Period {
    /// `millis` milliseconds, unless that is none.
    #[must_use]
    pub fn from_millis(millis: u64) -> Option<Self> {
        (millis > 0).then(|| Self(Duration::from_millis(millis)))
    }

    /// The period.
    #[must_use]
    pub const fn get(self) -> Duration {
        self.0
    }

    /// Whole milliseconds, as the period was made.
    pub(crate) fn millis(self) -> u64 {
        u64::try_from(self.0.as_millis()).unwrap_or(u64::MAX)
    }
}

/// The tag of [`Durability::Sync`].
const SYNC: u8 = 0;
/// The tag of [`Durability::Interval`].
const INTERVAL: u8 = 1;
/// The tag of [`Durability::Leader`].
const LEADER: u8 = 2;
/// The tag of [`Durability::Fast`].
const FAST: u8 = 3;

impl Durability {
    /// The key of the record of `namespace`'s durability.
    pub(crate) fn key(namespace: NamespaceId) -> Vec<u8> {
        [DURABILITIES, &namespace.get().to_be_bytes()].concat()
    }

    /// The namespace whose record has the key `key`.
    pub(crate) fn namespace(key: &[u8]) -> Result<NamespaceId, DecodeError> {
        let id = key.strip_prefix(DURABILITIES).ok_or(DecodeError::Invalid)?;
        let id: [u8; 4] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        Ok(NamespaceId::new(u32::from_be_bytes(id)))
    }

    /// Writes `0` for [`Durability::Sync`], `1 millis u64` for an
    /// interval, `2 millis u64` for the leader's, `3` for the fast path.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        let (tag, period) = match self {
            Self::Sync => return out.push(SYNC),
            Self::Fast => return out.push(FAST),
            Self::Interval(period) => (INTERVAL, period),
            Self::Leader(period) => (LEADER, period),
        };
        out.push(tag);
        out.extend_from_slice(&period.millis().to_le_bytes());
    }

    /// Its record, as [`Durability::encode`] writes it, or `None` for
    /// [`Durability::Sync`], which has none.
    pub(crate) fn record(self) -> Option<Vec<u8>> {
        (self != Self::Sync).then(|| {
            let mut out = Vec::new();
            self.encode(&mut out);
            out
        })
    }

    /// Reads what [`Durability::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SYNC => Ok(Self::Sync),
            INTERVAL => Period::from_millis(reader.read()?)
                .map(Self::Interval)
                .ok_or(DecodeError::Invalid),
            LEADER => Period::from_millis(reader.read()?)
                .map(Self::Leader)
                .ok_or(DecodeError::Invalid),
            FAST => Ok(Self::Fast),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// Decodes a whole record.
    pub(crate) fn from_record(record: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(record);
        let durability = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(durability)
    }
}

/// `sync`, `interval 100ms`, `leader 100ms` or `fast`.
impl fmt::Display for Durability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sync => f.write_str("sync"),
            Self::Fast => f.write_str("fast"),
            Self::Interval(period) => write!(f, "interval {}ms", period.millis()),
            Self::Leader(period) => write!(f, "leader {}ms", period.millis()),
        }
    }
}

/// A durability that is none of `sync`, `interval <ms>`, `leader <ms>`
/// and `fast`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "the durability is `sync`, `interval <milliseconds>`, `leader <milliseconds>` (at least 1) or `fast`"
)]
pub struct BadDurability;

/// `sync`, `interval <ms>`, `leader <ms>`, with or without the `ms`, or
/// `fast`, as [`Durability`]'s `Display` writes it.
impl FromStr for Durability {
    type Err = BadDurability;

    fn from_str(text: &str) -> Result<Self, BadDurability> {
        let words: Vec<&str> = text.split_whitespace().collect();
        match words.as_slice() {
            ["sync"] => Ok(Self::Sync),
            ["fast"] => Ok(Self::Fast),
            ["interval", millis] => period(millis).map(Self::Interval),
            ["leader", millis] => period(millis).map(Self::Leader),
            _ => Err(BadDurability),
        }
    }
}

/// The period `millis` spells, with or without the `ms`.
fn period(millis: &str) -> Result<Period, BadDurability> {
    let millis = millis.strip_suffix("ms").unwrap_or(millis);
    let millis = millis.parse().map_err(|_| BadDurability)?;
    Period::from_millis(millis).ok_or(BadDurability)
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_shard::NamespaceId;
    use proptest::prelude::*;

    use super::{BadDurability, Durability, Period};

    pub(crate) fn durabilities() -> impl Strategy<Value = Durability> {
        prop_oneof![
            Just(Durability::Sync),
            Just(Durability::Fast),
            (1..=u64::MAX)
                .prop_map(|millis| { Durability::Interval(Period::from_millis(millis).unwrap()) }),
            (1..=u64::MAX)
                .prop_map(|millis| { Durability::Leader(Period::from_millis(millis).unwrap()) }),
        ]
    }

    proptest! {
        #[test]
        fn a_record_reads_back(durability in durabilities()) {
            let mut encoded = Vec::new();
            durability.encode(&mut encoded);
            prop_assert_eq!(Durability::from_record(&encoded), Ok(durability));
            match durability.record() {
                None => prop_assert_eq!(durability, Durability::Sync),
                Some(record) => prop_assert_eq!(record, encoded),
            }
            prop_assert_eq!(durability.to_string().parse(), Ok(durability));
        }

        #[test]
        fn a_key_names_its_namespace(id in any::<u32>()) {
            let namespace = NamespaceId::new(id);
            prop_assert_eq!(Durability::namespace(&Durability::key(namespace)), Ok(namespace));
        }

        #[test]
        fn any_record_decodes_or_fails(bytes in proptest::collection::vec(any::<u8>(), 0..12)) {
            let _total = Durability::from_record(&bytes);
        }
    }

    #[test]
    fn records_are_laid_out_as_documented() {
        let period = Period::from_millis(100).unwrap();
        assert_eq!(
            Durability::Interval(period).record(),
            Some([&[1][..], &100_u64.to_le_bytes()].concat()),
            "interval"
        );
        assert_eq!(
            Durability::Leader(period).record(),
            Some([&[2][..], &100_u64.to_le_bytes()].concat()),
            "leader"
        );
        assert_eq!(Durability::Sync.record(), None, "sync has none");
        assert_eq!(Durability::Fast.record(), Some(vec![3]), "fast");
        assert_eq!(
            Durability::key(NamespaceId::new(2)),
            b"durability/\0\0\0\x02".to_vec()
        );
        assert_eq!(period.get(), std::time::Duration::from_millis(100));
    }

    #[test]
    fn bad_records_and_keys_do_not_decode() {
        for tag in [1, 2] {
            let zero = [&[tag][..], &0_u64.to_le_bytes()].concat();
            assert_eq!(Durability::from_record(&zero), Err(DecodeError::Invalid));
        }
        assert_eq!(Durability::from_record(&[0]), Ok(Durability::Sync));
        assert_eq!(Durability::from_record(&[4]), Err(DecodeError::Tag(4)));
        let long = [&[1][..], &1_u64.to_le_bytes(), &[0]].concat();
        assert!(Durability::from_record(&long).is_err(), "trailing");
        for key in [&b"durability/\0\0\x02"[..], b"durabilitY/\0\0\0\x02"] {
            assert_eq!(Durability::namespace(key), Err(DecodeError::Invalid));
        }
    }

    #[test]
    fn the_console_spells_it_out() {
        let period = |millis| Durability::Interval(Period::from_millis(millis).unwrap());
        let leader = |millis| Durability::Leader(Period::from_millis(millis).unwrap());
        for (text, durability) in [
            ("sync", Ok(Durability::Sync)),
            ("interval 100", Ok(period(100))),
            ("interval 100ms", Ok(period(100))),
            ("interval  5ms", Ok(period(5))),
            ("interval 0", Err(BadDurability)),
            ("interval", Err(BadDurability)),
            ("interval x", Err(BadDurability)),
            ("leader 7ms", Ok(leader(7))),
            ("leader 7", Ok(leader(7))),
            ("leader 0", Err(BadDurability)),
            ("leader", Err(BadDurability)),
            ("none", Err(BadDurability)),
            ("sync now", Err(BadDurability)),
            ("fast", Ok(Durability::Fast)),
            ("fast 5", Err(BadDurability)),
        ] {
            assert_eq!(text.parse::<Durability>(), durability, "{text}");
        }
        assert_eq!(period(100).to_string(), "interval 100ms");
        assert_eq!(leader(100).to_string(), "leader 100ms");
        assert_eq!(Durability::Sync.to_string(), "sync");
        assert_eq!(Durability::Fast.to_string(), "fast");
        assert_eq!(Durability::default(), Durability::Sync);
    }
}
