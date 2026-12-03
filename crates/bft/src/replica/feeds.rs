//! Who may import keys into a shard, and where: its feeds.
//!
//! A shard cannot check the keys a crash fault tolerant namespace hands
//! it, so it takes them on the word of that namespace's operator, and
//! only where its committee let that operator feed it: a [`Feed`] names
//! the operator, the namespace the keys come from, and the span they may
//! land in. The feeds are part of the shard's [`Terms`](super::Terms), set
//! by an amendment a quorum of the committee signs, or listed by the
//! registry the terms follow. Each operator holds one span for each
//! namespace it feeds from; a later feed takes the place of the one
//! before, and one [`Grant::Withdrawn`] takes it away. A feed is checked
//! when an import opens: one taken away leaves the imports it opened to
//! seal or drop.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_storage::{NamespaceId, Span};

use crate::wire::{put_count, read_count};

/// Leave for an operator to import keys from a namespace it runs into a
/// span of the shard, or the end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    operator: Principal,
    source: NamespaceId,
    grant: Grant,
}

/// What a feed grants its operator.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Grant {
    /// Imports into this span, in place of any span granted before.
    Into(Span),
    /// No imports: it takes away the span granted before.
    Withdrawn,
}

/// The tag of [`Grant::Withdrawn`].
const WITHDRAWN: u8 = 0;
/// The tag of [`Grant::Into`].
const INTO: u8 = 1;

impl Feed {
    /// Leave for `operator` to import keys of `source` into `span`.
    #[must_use]
    pub const fn new(operator: Principal, source: NamespaceId, span: Span) -> Self {
        Self {
            operator,
            source,
            grant: Grant::Into(span),
        }
    }

    /// The end of `operator`'s leave to import keys of `source`.
    #[must_use]
    pub const fn withdrawn(operator: Principal, source: NamespaceId) -> Self {
        Self {
            operator,
            source,
            grant: Grant::Withdrawn,
        }
    }

    /// Who imports.
    #[must_use]
    pub const fn operator(&self) -> Principal {
        self.operator
    }

    /// The namespace the keys come from.
    #[must_use]
    pub const fn source(&self) -> NamespaceId {
        self.source
    }

    /// What it grants.
    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    /// Writes the operator with its length, the namespace, `u32`, then
    /// the grant: 1 and the span, or 0 for a withdrawal.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a part is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.operator.as_bytes())?;
        out.write_all(&self.source.get().to_le_bytes())?;
        match &self.grant {
            Grant::Into(span) => {
                out.write_all(&[INTO])?;
                span.encode(out)
            }
            Grant::Withdrawn => out.write_all(&[WITHDRAWN]),
        }
    }

    /// Reads what [`Feed::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the operator, grant or span does not
    /// parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let operator = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        let source = NamespaceId::new(reader.read()?);
        match reader.read::<u8>()? {
            INTO => Ok(Self::new(operator, source, Span::decode(reader)?)),
            WITHDRAWN => Ok(Self::withdrawn(operator, source)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Shows `<operator> from <namespace> into <span>`, or `<operator> from
/// <namespace> withdrawn`.
impl fmt::Display for Feed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} from {} ", self.operator, self.source)?;
        match &self.grant {
            Grant::Into(span) => write!(f, "into {span}"),
            Grant::Withdrawn => f.write_str("withdrawn"),
        }
    }
}

/// The feeds of a shard, one span for each operator and namespace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Feeds {
    spans: BTreeMap<(Principal, NamespaceId), Span>,
}

impl Feeds {
    /// None.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            spans: BTreeMap::new(),
        }
    }

    /// The same feeds, and `feed` in place of the one its operator had
    /// from its namespace, or without that one if `feed` withdraws it.
    #[must_use]
    pub fn with(mut self, feed: Feed) -> Self {
        self.set(feed);
        self
    }

    /// Takes `feed` in place of the one its operator had from its
    /// namespace, or takes that one away if `feed` withdraws it.
    pub(crate) fn set(&mut self, feed: Feed) {
        let at = (feed.operator, feed.source);
        drop(match feed.grant {
            Grant::Into(span) => self.spans.insert(at, span),
            Grant::Withdrawn => self.spans.remove(&at),
        });
    }

    /// The namespace from which `operator` may import every key of
    /// `span`, if any: the first it feeds from.
    pub(crate) fn source(&self, operator: Principal, span: &Span) -> Option<NamespaceId> {
        let (start, end) = span.clip(Bound::Unbounded, Bound::Unbounded);
        self.spans
            .range((operator, NamespaceId::new(0))..)
            .take_while(|((fed, _), _)| *fed == operator)
            .find(|(_, fed)| fed.holds(start, end))
            .map(|((_, source), _)| *source)
    }

    /// Each feed, by operator and namespace.
    pub fn iter(&self) -> impl Iterator<Item = Feed> + '_ {
        self.spans
            .iter()
            .map(|((operator, source), span)| Feed::new(*operator, *source, span.clone()))
    }

    /// Writes the count of feeds, `u32`, then each, by operator and
    /// namespace.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.spans.len())?;
        self.iter().try_for_each(|feed| feed.encode(out))
    }

    /// Reads what [`Feeds::encode`] wrote: the feeds must come in order,
    /// each operator and namespace once, and grant a span.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut spans = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let feed = Feed::decode(reader)?;
            let at = (feed.operator, feed.source);
            let Grant::Into(span) = feed.grant else {
                return Err(DecodeError::Invalid);
            };
            if spans.last_key_value().is_some_and(|(last, _)| *last >= at) {
                return Err(DecodeError::Invalid);
            }
            drop(spans.insert(at, span));
        }
        Ok(Self { spans })
    }
}

impl FromIterator<Feed> for Feeds {
    fn from_iter<I: IntoIterator<Item = Feed>>(iter: I) -> Self {
        iter.into_iter().fold(Self::none(), Self::with)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::Principal;
    use oleaph_storage::{End, NamespaceId, Span};
    use proptest::prelude::*;

    use super::{Feed, Feeds};
    use crate::fixture::key;

    fn operator(seed: u64) -> Principal {
        Principal::of(&key(seed).verifying_key())
    }

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
    }

    fn encoded(feeds: &Feeds) -> Vec<u8> {
        let mut out = Vec::new();
        feeds.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Feeds, DecodeError> {
        let mut reader = Reader::new(bytes);
        let feeds = Feeds::decode(&mut reader)?;
        reader.finish()?;
        Ok(feeds)
    }

    #[test]
    fn an_operator_imports_only_inside_a_span_it_feeds() {
        let (one, two) = (operator(1), operator(2));
        let feeds = Feeds::none()
            .with(Feed::new(one, NamespaceId::new(3), span("c", "f")))
            .with(Feed::new(one, NamespaceId::new(5), span("m", "p")))
            .with(Feed::new(two, NamespaceId::new(4), span("a", "z")));
        let source = |operator, start, end| feeds.source(operator, &span(start, end));
        assert_eq!(source(one, "c", "f"), Some(NamespaceId::new(3)), "all");
        assert_eq!(source(one, "d", "e"), Some(NamespaceId::new(3)), "within");
        assert_eq!(source(one, "n", "o"), Some(NamespaceId::new(5)), "another");
        assert_eq!(source(one, "b", "e"), None, "before");
        assert_eq!(source(one, "d", "g"), None, "past");
        assert_eq!(source(one, "d", "n"), None, "across two");
        assert_eq!(source(two, "d", "e"), Some(NamespaceId::new(4)), "theirs");
        assert_eq!(source(operator(3), "d", "e"), None, "a stranger");
        let everything = Span::new("", End::Unbounded).unwrap();
        assert_eq!(feeds.source(two, &everything), None, "unbounded");
    }

    #[test]
    fn a_later_feed_takes_the_place_of_the_one_before() {
        let one = operator(1);
        let feeds = Feeds::none()
            .with(Feed::new(one, NamespaceId::new(3), span("c", "f")))
            .with(Feed::new(one, NamespaceId::new(3), span("x", "y")));
        assert_eq!(feeds.source(one, &span("c", "f")), None, "gone");
        assert_eq!(
            feeds.source(one, &span("x", "y")),
            Some(NamespaceId::new(3)),
            "in its place"
        );
        assert_eq!(feeds.iter().count(), 1, "one");
        let gone = feeds.with(Feed::withdrawn(one, NamespaceId::new(3)));
        assert_eq!(gone.source(one, &span("x", "y")), None, "withdrawn");
        assert_eq!(gone, Feeds::none(), "none left");
    }

    #[test]
    fn feeds_decode_only_in_order() {
        let first = Feed::new(operator(1), NamespaceId::new(3), span("c", "f"));
        let second = Feed::new(operator(1), NamespaceId::new(4), span("c", "f"));
        let feeds: Feeds = [first.clone(), second.clone()].into_iter().collect();
        assert_eq!(decoded(&encoded(&feeds)), Ok(feeds), "round trip");
        let mut swapped = 2_u32.to_le_bytes().to_vec();
        second.encode(&mut swapped).unwrap();
        first.encode(&mut swapped).unwrap();
        assert_eq!(decoded(&swapped), Err(DecodeError::Invalid), "swapped");
        let mut twice = 2_u32.to_le_bytes().to_vec();
        first.encode(&mut twice).unwrap();
        first.encode(&mut twice).unwrap();
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid), "twice");
        let mut withdrawn = 1_u32.to_le_bytes().to_vec();
        Feed::withdrawn(operator(1), NamespaceId::new(3))
            .encode(&mut withdrawn)
            .unwrap();
        assert_eq!(
            decoded(&withdrawn),
            Err(DecodeError::Invalid),
            "a withdrawal is no feed to keep"
        );
        let mut stranger = 1_u32.to_le_bytes().to_vec();
        stranger.extend_from_slice(&30_u32.to_le_bytes());
        stranger.extend_from_slice(&[1; 30]);
        assert_eq!(
            decoded(&stranger),
            Err(DecodeError::Invalid),
            "too long a principal"
        );
    }

    #[test]
    fn a_feed_shows_who_imports_from_where_into_what() {
        let feed = Feed::new(operator(1), NamespaceId::new(3), span("c", "f"));
        assert_eq!(
            feed.to_string(),
            format!("{} from ns3 into {}", operator(1), span("c", "f"))
        );
        let withdrawn = Feed::withdrawn(operator(1), NamespaceId::new(3));
        assert_eq!(
            withdrawn.to_string(),
            format!("{} from ns3 withdrawn", operator(1))
        );
    }

    proptest! {
        #[test]
        fn feeds_round_trip(
            feeds in proptest::collection::vec(
                (1_u64..4, any::<u32>(), proptest::collection::vec(any::<u8>(), 0..3)),
                0..5,
            ),
        ) {
            let feeds: Feeds = feeds
                .into_iter()
                .map(|(seed, source, start)| {
                    let span = Span::new(start, End::Unbounded).unwrap();
                    Feed::new(operator(seed), NamespaceId::new(source), span)
                })
                .collect();
            prop_assert_eq!(decoded(&encoded(&feeds)), Ok(feeds));
        }

        #[test]
        fn a_feed_round_trips(seed in 1_u64..4, source in any::<u32>(), into in any::<bool>()) {
            let (operator, source) = (operator(seed), NamespaceId::new(source));
            let feed = if into {
                Feed::new(operator, source, span("c", "f"))
            } else {
                Feed::withdrawn(operator, source)
            };
            let mut bytes = Vec::new();
            feed.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Feed::decode(&mut reader), Ok(feed));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _feeds = decoded(&bytes);
        }
    }
}
