//! What a call that runs away from its shards runs on: the keys it read
//! from them so far, and what its reads of their graph found.
//!
//! Where the call reaches a key or a vertex not read yet, it stops and says which, so
//! that whoever runs it reads it from its shard and runs the call
//! again. The call is deterministic, so each run reads what the one before
//! read, and one more: it comes to an end within as many runs as it makes
//! reads.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_graph::{Finding, Gathered, GlobalVertexId, GraphRead, Opening, Place, Roster};

use crate::command::script::Holding;
use crate::command::script::worked::{Elsewhere, Recalled, Recalling};
use crate::command::txn::{KeyRange, ReadSet};
use crate::error::{Error, Result};
use crate::group::{holds_partition, holds_partitions};
use crate::lifetime::Lifetime;
use crate::outcome::Abort;
use crate::span::{End, Limit, Span, Spans, Window};

/// What a call stopped at: what it reached before it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a call reads a key, a span or the graph; whoever runs it reads each"
)]
pub enum Missing {
    /// The values of keys, one at least: all the call could name before it
    /// went on ([`Holding::beside`]).
    Keys(Vec<Vec<u8>>),
    /// The entries that windows ask for, one at least: all the call could name
    /// before it went on ([`Holding::windows`]).
    Windows(Vec<Window>),
    /// What reads of the graph find, one at least: all the call could name
    /// before it went on ([`Graphing::read_each`](crate::Graphing::read_each)).
    Graph(Vec<GraphRead>),
    /// What a roster finds: of some of its partitions at least, the first
    /// among them.
    Listed(Roster),
    /// The result for a question, which may be kept beside the shards.
    Result(Vec<u8>),
}

/// A key and the value it holds.
type Entry = (Vec<u8>, Vec<u8>);

/// The keys of a whole span that hold a value, in order, with it.
type Entries = Vec<Entry>;

/// Which partitions the vertices a call adds go to for the sake of their
/// neighbors.
///
/// The numbers of a partition are given in turn, so of the calls that add to
/// one at the same moment one goes on, and the others run again. Next to a
/// vertex of many neighbors they would meet again and again; so one refused
/// leaves the partition for one close to it, which stays on its shard nearly
/// always.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a call ran before and was refused, or others were, or none"
)]
pub enum Settling {
    /// The one that holds most of them, while there is room; without
    /// neighbors, one of the few open.
    #[default]
    Beside,
    /// The same, but one of many without neighbors.
    Apart,
    /// One drawn among those close to that; one of many without neighbors.
    Around,
}

impl Settling {
    /// How many partitions take the vertices without neighbors at first.
    #[must_use]
    pub const fn opening(self) -> Opening {
        match self {
            Self::Beside => Opening::One,
            Self::Apart | Self::Around => Opening::Many,
        }
    }

    /// `place`, near the neighbors, or where else it leads.
    #[must_use]
    pub fn settle(self, place: Place) -> Place {
        match self {
            Self::Beside | Self::Apart => place,
            Self::Around => place.around(),
        }
    }

    /// Appends it: 0 beside, 1 around or 2 apart.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Beside => BESIDE,
            Self::Around => AROUND,
            Self::Apart => APART,
        });
    }

    /// Takes it off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is anything else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            BESIDE => Self::Beside,
            AROUND => Self::Around,
            APART => Self::Apart,
            other => return Err(DecodeError::Tag(other)),
        })
    }

    /// Where the vertices of a run go: the first of a call, or one after
    /// another was `refused`, by where that one's went and why it was.
    #[must_use]
    pub const fn after(refused: Option<(Self, &Abort)>) -> Self {
        match refused {
            None => Self::Beside,
            Some((_, Abort::Redrawn)) => Self::Around,
            Some((settling, _)) => settling,
        }
    }
}

/// What was read for a call: the values of keys, every key of whole spans,
/// and what reads of the graph found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scout {
    /// Keys in no span below, each with its value, or nothing.
    values: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    /// Spans by their first keys, each with its end: no two of them meet.
    spans: BTreeMap<Vec<u8>, (End, Entries)>,
    /// Of the graph, before the call changed anything.
    gathered: Gathered,
    settling: Settling,
    /// What finds the results the call asks for.
    results: Elsewhere,
}

impl Scout {
    /// Nothing read, for a call whose vertices go where `settling` says.
    #[must_use]
    pub fn new(settling: Settling) -> Self {
        Self {
            settling,
            ..Self::default()
        }
    }

    /// The same, for a call whose results `results` finds: it
    /// [stops](Missing::Result) at each that was not looked for yet.
    #[must_use]
    pub fn finding(self, results: Arc<dyn Recalling>) -> Self {
        Self {
            results: results.into(),
            ..self
        }
    }

    /// Where the vertices the call adds go.
    pub(in crate::command) const fn settling(&self) -> Settling {
        self.settling
    }

    /// Whether what `key` holds, or that it holds nothing, was read.
    #[must_use]
    pub fn has_read(&self, key: &[u8]) -> bool {
        let before = self
            .spans
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(key)))
            .next_back();
        self.values.contains_key(key) || before.is_some_and(|(_, (end, _))| end.is_after(key))
    }

    /// Notes that `key` holds `value`, or nothing.
    pub fn read(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        if self.spanning(&key).is_none() {
            let _before = self.values.insert(key, value);
        }
    }

    /// Notes that `entries`, in any order, are every key of `span` that holds a
    /// value.
    pub fn scanned(&mut self, span: &Span, entries: Entries) {
        let mut from = span.start().to_vec();
        let mut to = span.end().clone();
        let mut held: BTreeMap<Vec<u8>, Vec<u8>> = entries.into_iter().collect();
        // One span takes the place of all it meets.
        let met: Vec<Vec<u8>> = self
            .spans
            .iter()
            .filter(|(start, (end, _))| reaches(&to, start) && reaches(end, &from))
            .map(|(start, _)| start.clone())
            .collect();
        for start in met {
            if let Some((end, before)) = self.spans.remove(&start) {
                held.extend(before);
                from = from.min(start);
                to = later(to, end);
            }
        }
        self.values
            .retain(|key, _| *key < from || !to.is_after(key));
        let _none = self.spans.insert(from, (to, held.into_iter().collect()));
    }

    /// Notes that `read` of the graph found `finding`.
    pub fn looked(&mut self, read: GraphRead, finding: Finding) {
        self.gathered.note(read, finding);
    }

    /// Notes that `roster` of the graph found `listed`.
    pub fn listed(&mut self, roster: Roster, listed: Vec<GlobalVertexId>) {
        self.gathered.note_listed(roster, listed);
    }

    /// Whether it knows what `roster` finds.
    #[must_use]
    pub fn has_listed(&self, roster: &Roster) -> bool {
        self.gathered.has_listed(roster)
    }

    /// What was read of the graph, which it no longer holds, for the call to
    /// run on.
    pub(in crate::command) fn take_gathered(&mut self) -> Gathered {
        std::mem::take(&mut self.gathered)
    }

    /// Has it hold `gathered`, what was read of the graph.
    pub(in crate::command) fn put_gathered(&mut self, gathered: Gathered) {
        self.gathered = gathered;
    }

    /// The end and the entries of the span read whole that holds `key`.
    fn spanning(&self, key: &[u8]) -> Option<&(End, Entries)> {
        let (_start, held) = self
            .spans
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(key)))
            .next_back()?;
        held.0.is_after(key).then_some(held)
    }

    /// The first keys of `asked` in no span read whole, up to the next one.
    fn gap(&self, asked: &Span) -> Option<Span> {
        let start = match self.spanning(asked.start()) {
            Some((End::Before(end), _)) => end.as_slice(),
            Some((End::Unbounded, _)) => return None,
            None => asked.start(),
        };
        let next = self
            .spans
            .range::<[u8], _>((Bound::Excluded(start), Bound::Unbounded))
            .next();
        let end = match (next, asked.end()) {
            (Some((next, _)), End::Before(end)) => End::Before(next.min(end).clone()),
            (Some((next, _)), End::Unbounded) => End::Before(next.clone()),
            (None, end) => end.clone(),
        };
        Span::new(start, end)
    }

    /// The keys of `asked` in no span read whole.
    fn gaps(&self, asked: &Span) -> Spans {
        let mut gaps = Spans::default();
        let mut rest = Some(asked.clone());
        while let Some(gap) = rest.and_then(|rest| self.gap(&rest)) {
            gaps.insert(&gap);
            rest = gap.beyond(asked, Order::Ascending);
        }
        gaps
    }

    /// The part of `window`'s span that was read, from its first end on, with
    /// its entries in key order.
    fn leading(&self, window: &Window) -> Option<(Span, &[Entry])> {
        let span = window.span();
        let (start, (end, entries)) = match window.order() {
            Order::Ascending => {
                let upto = (Bound::Unbounded, Bound::Included(span.start()));
                self.spans.range::<[u8], _>(upto).next_back()?
            }
            Order::Descending => {
                let before = (Bound::Unbounded, span.end().bound());
                self.spans.range::<[u8], _>(before).next_back()?
            }
        };
        let read = Spans::from(&Span::new(start.clone(), end.clone())?);
        let lead = read.leading(span, window.order())?;
        let entries = between(entries, &lead);
        Some((lead, entries))
    }

    /// What to read next for `rest`, none of whose first keys were read: all
    /// it lacks, or what comes first of it when that may be enough.
    fn lacking(&self, rest: &Window) -> Vec<Window> {
        let gaps = self.gaps(rest.span());
        let mut gaps = gaps
            .iter()
            .map(|gap| Window::new(gap, rest.order(), rest.limit()));
        if rest.limit() == Limit::NONE {
            return gaps.collect();
        }
        let first = match rest.order() {
            Order::Ascending => gaps.next(),
            Order::Descending => gaps.last(),
        };
        first.into_iter().collect()
    }

    /// The entries `window` asks for, in its order; what to read next, when
    /// they were not all read.
    fn through(&self, window: &Window) -> Result<Entries, Vec<Window>> {
        let Some((lead, held)) = self.leading(window) else {
            return Err(self.lacking(window));
        };
        let mut entries = held.to_vec();
        if window.order() == Order::Descending {
            entries.reverse();
        }
        if let Some(full) = window.full(&entries) {
            entries.truncate(full);
            return Ok(entries);
        }
        let limit = entries
            .iter()
            .fold(window.limit(), |left, (key, value)| left.after(key, value));
        lead.beyond(window.span(), window.order())
            .map_or(Ok(entries), |rest| {
                Err(self.lacking(&Window::new(rest, window.order(), limit)))
            })
    }

    /// The entries between `start` and `end`, unless some of them were not
    /// read.
    fn entries(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<&[Entry], Missing> {
        // An empty or reversed range holds no keys.
        let Some(asked) = Span::between(start, end) else {
            return Ok(&[]);
        };
        let gaps = self.gaps(&asked);
        if !gaps.is_empty() {
            return Err(Missing::Windows(gaps.iter().map(Window::from).collect()));
        }
        let held = self.spanning(asked.start());
        Ok(held.map_or(&[], |(_, entries)| between(entries, &asked)))
    }

    /// What of it lies in `held`.
    pub(crate) fn within(&self, held: &Spans) -> Self {
        let values = self.values.iter().filter(|(key, _)| held.contains(key));
        let mut spans = BTreeMap::new();
        for (read, entries) in self.spans() {
            for both in Spans::from(&read).within(held).iter() {
                let lie = between(entries, &both).to_vec();
                let _new = spans.insert(both.start().to_vec(), (both.end().clone(), lie));
            }
        }
        Self {
            values: values
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            spans,
            gathered: self.gathered.within(|vgps| holds_partitions(held, &vgps)),
            settling: self.settling,
            results: Elsewhere::default(),
        }
    }

    /// Whether each roster it read lies in one of the shards that hold
    /// `held`: none could vouch for one that runs on into the next.
    pub(crate) fn lists_in_one(&self, held: &[&Spans]) -> bool {
        let mut listed = self.gathered.listed();
        listed.all(|of| held.iter().any(|keys| holds_partitions(keys, &of)))
    }

    /// Whether everything but rosters that it read lies in `held`.
    pub(crate) fn lies_in(&self, held: &Spans) -> bool {
        let whole = |read: &Span| held.holds(Bound::Included(read.start()), read.end().bound());
        self.values.keys().all(|key| held.contains(key))
            && self.spans().all(|(read, _)| whole(&read))
            && self
                .gathered
                .reads()
                .all(|read| holds_partition(held, read.vgp()))
    }

    /// The keys it read one by one, each with what it holds.
    pub(crate) fn values(&self) -> impl Iterator<Item = (&[u8], Option<&[u8]>)> {
        self.values
            .iter()
            .map(|(key, value)| (key.as_slice(), value.as_deref()))
    }

    /// The spans it read whole, each with what its keys hold, in order.
    pub(crate) fn spans(&self) -> impl Iterator<Item = (Span, &[Entry])> {
        self.spans.iter().filter_map(|(start, (end, entries))| {
            let span = Span::new(start.clone(), end.clone())?;
            Some((span, entries.as_slice()))
        })
    }

    /// What a transaction that read it read of the keys.
    pub(crate) fn reads(&self) -> ReadSet {
        let ranges = self
            .spans()
            .map(|(span, _)| KeyRange::new(Bound::Included(span.start()), span.end().bound()));
        ReadSet::new(self.values.keys().cloned().collect(), ranges.collect())
    }

    /// Appends the settling, as [`Settling::encode`] writes it, then `count u32 | (key | 0, or 1 | value)* | count u32 | (span |
    /// count u32 | (key | value)*)* | gathered`, the keys in order, each key
    /// and value length prefixed, each span as [`Span::encode`] writes it and
    /// what was read of the graph as [`Gathered::encode`] does.
    ///
    /// # Errors
    ///
    /// When it is too large to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.settling.encode(out);
        put_len(out, self.values.len())?;
        for (key, value) in &self.values {
            put_bytes(out, key).map_err(Error::too_large)?;
            match value {
                None => out.push(NOTHING),
                Some(value) => {
                    out.push(HOLDS);
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
            }
        }
        put_len(out, self.spans.len())?;
        for (span, entries) in self.spans() {
            span.encode(out).map_err(Error::too_large)?;
            put_len(out, entries.len())?;
            for (key, value) in entries {
                put_bytes(out, key).map_err(Error::too_large)?;
                put_bytes(out, value).map_err(Error::too_large)?;
            }
        }
        let gathered = self.gathered.encode(out).map_err(std::io::Error::other);
        gathered.map_err(Error::too_large)
    }

    /// Reads what [`Scout::encode`] wrote, and nothing it does not write:
    /// one scout has one encoding.
    ///
    /// # Errors
    ///
    /// When it is anything else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut scout = Self::new(Settling::decode(reader)?);
        for _ in 0..reader.read::<u32>()? {
            let key = reader.bytes()?.to_vec();
            let value = match reader.read::<u8>()? {
                NOTHING => None,
                HOLDS => Some(reader.bytes()?.to_vec()),
                other => return Err(DecodeError::Tag(other)),
            };
            if scout
                .values
                .last_key_value()
                .is_some_and(|(last, _)| *last >= key)
            {
                return Err(DecodeError::Invalid);
            }
            let _new = scout.values.insert(key, value);
        }
        for _ in 0..reader.read::<u32>()? {
            let span = Span::decode(reader)?;
            let entries = entries_of(&span, reader)?;
            let past = scout.spans.last_key_value();
            let meets = past.is_some_and(|(_, (end, _))| reaches(end, span.start()));
            let doubles = scout
                .values
                .range::<[u8], _>((Bound::Included(span.start()), Bound::Unbounded))
                .next()
                .is_some_and(|(key, _)| span.contains(key));
            if meets || doubles {
                return Err(DecodeError::Invalid);
            }
            let held = (span.end().clone(), entries);
            let _new = scout.spans.insert(span.start().to_vec(), held);
        }
        scout.gathered = Gathered::decode(reader)?;
        Ok(scout)
    }
}

/// The tag of [`Settling::Beside`].
const BESIDE: u8 = 0;
/// The tag of [`Settling::Around`].
const AROUND: u8 = 1;
/// The tag of [`Settling::Apart`].
const APART: u8 = 2;
/// The tag of a key that held nothing.
const NOTHING: u8 = 0;
/// The tag of a key that held a value.
const HOLDS: u8 = 1;

/// Appends `len` as a `u32`.
pub(crate) fn put_len(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let len = u32::try_from(len).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&len.to_le_bytes());
    Ok(())
}

/// Reads the entries of `span`, in order.
fn entries_of(span: &Span, reader: &mut Reader<'_>) -> Result<Entries, DecodeError> {
    let mut entries = Entries::new();
    for _ in 0..reader.read::<u32>()? {
        let key = reader.bytes()?.to_vec();
        if !span.contains(&key) || entries.last().is_some_and(|(last, _)| *last >= key) {
            return Err(DecodeError::Invalid);
        }
        entries.push((key, reader.bytes()?.to_vec()));
    }
    Ok(entries)
}

/// Those of `entries`, which are in order, whose keys lie in `span`.
fn between<'read>(entries: &'read [Entry], span: &Span) -> &'read [Entry] {
    let first = entries.partition_point(|(key, _)| key.as_slice() < span.start());
    let past = entries.partition_point(|(key, _)| span.end().is_after(key));
    entries.get(first..past).unwrap_or_default()
}

/// Whether a span that ends at `end` holds or touches one that starts at
/// `start`, no earlier than it does.
fn reaches(end: &End, start: &[u8]) -> bool {
    match end {
        End::Before(end) => end.as_slice() >= start,
        End::Unbounded => true,
    }
}

/// The later of two ends.
fn later(one: End, other: End) -> End {
    match (one, other) {
        (End::Before(one), End::Before(other)) => End::Before(one.max(other)),
        (End::Unbounded, _) | (_, End::Unbounded) => End::Unbounded,
    }
}

/// The keys that were read; a read of any other stops the call.
impl Holding for Scout {
    type Error = Missing;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Missing> {
        let value = if let Some(value) = self.values.get(key) {
            value.as_ref()
        } else if let Some((_, entries)) = self.spanning(key) {
            let found = entries.binary_search_by(|(held, _)| held.as_slice().cmp(key));
            let entry = found.ok().and_then(|at| entries.get(at));
            entry.map(|(_, value)| value)
        } else {
            return Err(Missing::Keys(vec![key.to_vec()]));
        };
        Ok(value.map(|value| (value.clone(), Lifetime::Lasting)))
    }

    /// Goes on past a key it lacks, to name the others too.
    fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<(Vec<u8>, Lifetime)>>, Missing> {
        let mut found = Vec::with_capacity(keys.len());
        let mut lacks = Vec::new();
        for key in keys {
            match self.held(key) {
                Ok(held) => found.push(held),
                Err(_missing) if lacks.contains(key) => {}
                Err(_missing) => lacks.push(key.clone()),
            }
        }
        if lacks.is_empty() {
            Ok(found)
        } else {
            Err(Missing::Keys(lacks))
        }
    }

    /// Goes on past a window it lacks, likewise.
    fn windows(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Entries>>, Missing> {
        let mut found = Vec::with_capacity(windows.len());
        let mut lacks = Vec::new();
        for window in windows {
            match self.through(window) {
                Ok(entries) => found.push(entries),
                Err(rest) => {
                    let new = rest.into_iter().filter(|rest| !lacks.contains(rest));
                    let new: Vec<_> = new.collect();
                    lacks.extend(new);
                }
            }
        }
        if !lacks.is_empty() {
            return Err(Missing::Windows(lacks));
        }
        let count = found.iter().map(Vec::len).fold(0, usize::saturating_add);
        Ok((count <= most).then_some(found))
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Missing> {
        let entries = self.entries(start, end)?;
        Ok(entries.iter().map(|(key, _)| key.clone()).collect())
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Missing> {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let entry = self.entries(start, end)?.get(index);
        Ok(entry.map(|(key, _)| key.clone()))
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, Missing> {
        let count = self.entries(start, end)?.len();
        Ok(u64::try_from(count).unwrap_or(u64::MAX))
    }

    fn result(&mut self, question: &[u8]) -> Result<Recalled, Missing> {
        let recalled = self.results.recall(question);
        recalled.ok_or_else(|| Missing::Result(question.to_vec()))
    }
}

/// Whether `held`, the entries of a span in order, are those `said` holds:
/// looks no further than the first that is not.
pub(crate) fn holds_just<'state, E>(
    held: impl Iterator<Item = Result<(Cow<'state, [u8]>, Cow<'state, [u8]>), E>>,
    said: &[(Vec<u8>, Vec<u8>)],
) -> Result<bool, E> {
    let mut said = said.iter();
    for entry in held {
        let (key, value) = entry?;
        let alike = said.next().is_some_and(|(k, v)| *k == *key && *v == *value);
        if !alike {
            return Ok(false);
        }
    }
    Ok(said.next().is_none())
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::{Excluded, Included, Unbounded};

    use oleaph_codec::{DecodeError, Order, Reader};
    use proptest::prelude::*;

    use super::{BESIDE, Missing, Scout, Settling};
    use crate::command::script::Holding as _;
    use crate::lifetime::Lifetime;
    use crate::outcome::Abort;
    use crate::span::{End, Limit, Span, Spans, Window};

    fn span(start: &str, end: Option<&str>) -> Span {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.into()));
        Span::new(start, end).unwrap()
    }

    fn held(spans: impl IntoIterator<Item = Span>) -> Spans {
        let mut held = Spans::default();
        spans.into_iter().for_each(|span| held.insert(&span));
        held
    }

    fn lacks(spans: impl IntoIterator<Item = Span>) -> Missing {
        Missing::Windows(spans.into_iter().map(Window::from).collect())
    }

    fn entries(keys: &[&str]) -> Vec<(Vec<u8>, Vec<u8>)> {
        keys.iter()
            .map(|key| ((*key).into(), b"1".to_vec()))
            .collect()
    }

    fn decoded(bytes: &[u8]) -> Result<Scout, DecodeError> {
        let mut reader = Reader::new(bytes);
        let scout = Scout::decode(&mut reader)?;
        reader.finish()?;
        Ok(scout)
    }

    #[test]
    fn it_tells_which_keys_it_read() {
        let mut scout = Scout::default();
        scout.read(b"a".to_vec(), None);
        scout.scanned(&span("c", Some("e")), entries(&["d"]));
        for (key, was_read) in [
            ("a", true),
            ("b", false),
            ("c", true),
            ("cc", true),
            ("e", false),
        ] {
            assert_eq!(scout.has_read(key.as_bytes()), was_read, "{key}");
        }
    }

    #[test]
    fn a_key_not_read_stops_the_call_and_one_read_answers() {
        let mut scout = Scout::default();
        assert_eq!(scout.held(b"k"), Err(Missing::Keys(vec![b"k".to_vec()])));
        scout.read(b"k".to_vec(), Some(b"v".to_vec()));
        scout.read(b"none".to_vec(), None);
        assert_eq!(
            scout.held(b"k"),
            Ok(Some((b"v".to_vec(), Lifetime::Lasting)))
        );
        assert_eq!(scout.held(b"none"), Ok(None), "read as holding nothing");
    }

    #[test]
    fn a_span_read_whole_answers_its_keys_and_the_ranges_within_it() {
        let mut scout = Scout::default();
        assert_eq!(
            scout.keys_between(Included(b"b"), Excluded(b"d")),
            Err(lacks([span("b", Some("d"))]))
        );
        scout.scanned(&span("b", Some("e")), entries(&["b", "c"]));
        scout.read(b"d".to_vec(), None);
        assert_eq!(scout.values().count(), 0, "the span holds it");
        assert_eq!(
            scout.held(b"c"),
            Ok(Some((b"1".to_vec(), Lifetime::Lasting)))
        );
        assert_eq!(scout.held(b"c\x00"), Ok(None), "holding nothing");
        assert_eq!(
            scout.keys_between(Excluded(b"b"), Included(b"d")),
            Ok(vec![b"c".to_vec()])
        );
        let whole = (Included(b"b".as_slice()), Excluded(b"e".as_slice()));
        assert_eq!(
            scout.keys_between(whole.0, whole.1),
            Ok(vec![b"b".to_vec(), b"c".to_vec()])
        );
        assert_eq!(scout.count_between(whole.0, whole.1), Ok(2));
        assert_eq!(
            scout.nth_between(whole.0, whole.1, 1),
            Ok(Some(b"c".to_vec()))
        );
        assert_eq!(scout.nth_between(whole.0, whole.1, 2), Ok(None));
        assert_eq!(
            scout.keys_between(Included(b"b"), Included(b"e")),
            Err(lacks([span("e", Some("e\x00"))])),
            "one key past it"
        );
        assert_eq!(
            scout.keys_between(Included(b"a"), Excluded(b"c")),
            Err(lacks([span("a", Some("b"))])),
            "from before it"
        );
        assert_eq!(
            scout.keys_between(Included(b"c"), Unbounded),
            Err(lacks([span("e", None)])),
            "to no end"
        );
        assert_eq!(scout.held(b"e"), Err(Missing::Keys(vec![b"e".to_vec()])));
        assert_eq!(
            scout.keys_between(Included(b"d"), Excluded(b"c")),
            Ok(Vec::new()),
            "a reversed range"
        );
    }

    #[test]
    fn a_span_to_no_end_answers_every_range_from_its_start() {
        let mut scout = Scout::default();
        scout.scanned(&span("", None), entries(&["x"]));
        assert_eq!(
            scout.keys_between(Unbounded, Unbounded),
            Ok(vec![b"x".to_vec()])
        );
        assert_eq!(
            scout.keys_between(Included(b"y"), Unbounded),
            Ok(Vec::new())
        );
        assert_eq!(scout.held(b"a"), Ok(None));
    }

    #[test]
    fn spans_that_meet_become_one_and_take_in_the_keys_read_there() {
        let mut scout = Scout::default();
        for key in ["a", "b", "d", "h"] {
            scout.read(key.into(), None);
        }
        scout.scanned(&span("b", Some("d")), entries(&["c"]));
        scout.scanned(&span("f", Some("h")), entries(&["g"]));
        assert_eq!(scout.spans().count(), 2, "apart");
        // From the end of one to within the other.
        scout.scanned(&span("d", Some("g")), entries(&["e"]));
        let spans: Vec<_> = scout
            .spans()
            .map(|(span, held)| (span, held.to_vec()))
            .collect();
        assert_eq!(spans, [(span("b", Some("h")), entries(&["c", "e", "g"]))]);
        let alone: Vec<&[u8]> = scout.values().map(|(key, _)| key).collect();
        assert_eq!(alone, [b"a", b"h"], "outside it");
    }

    #[test]
    fn what_lies_in_a_span_is_cut_to_it() {
        let mut scout = Scout::default();
        scout.read(b"a".to_vec(), None);
        scout.scanned(&span("c", Some("p")), entries(&["d", "m"]));
        let left = scout.within(&held([span("", Some("m"))]));
        assert_eq!(left.values().count(), 1);
        let spans: Vec<_> = left
            .spans()
            .map(|(span, held)| (span, held.to_vec()))
            .collect();
        assert_eq!(spans, [(span("c", Some("m")), entries(&["d"]))]);
        let right = scout.within(&held([span("m", None)]));
        let mut expected = Scout::default();
        expected.scanned(&span("m", Some("p")), entries(&["m"]));
        assert_eq!(right, expected);
        assert_eq!(scout.within(&held([span("q", None)])), Scout::default());
    }

    #[test]
    fn what_lies_in_several_spans_is_cut_to_each() {
        let mut scout = Scout::default();
        for key in ["a", "x", "z"] {
            scout.read(key.into(), None);
        }
        scout.scanned(&span("c", Some("p")), entries(&["d", "f", "m"]));
        let ends = scout.within(&held([span("", Some("e")), span("k", Some("y"))]));
        let mut expected = Scout::default();
        expected.read(b"a".to_vec(), None);
        expected.read(b"x".to_vec(), None);
        expected.scanned(&span("c", Some("e")), entries(&["d"]));
        expected.scanned(&span("k", Some("p")), entries(&["m"]));
        assert_eq!(ends, expected);
    }

    #[test]
    fn it_lies_in_keys_that_hold_all_it_read() {
        let mut scout = Scout::default();
        scout.read(b"a".to_vec(), None);
        scout.scanned(&span("c", Some("p")), entries(&["d"]));
        let lies = |spans: &[Span]| scout.lies_in(&held(spans.iter().cloned()));
        assert!(lies(&[span("a", Some("b")), span("c", Some("p"))]));
        assert!(lies(&[span("a", Some("e")), span("e", None)]), "that touch");
        assert!(!lies(&[span("b", None)]), "but for a key");
        assert!(!lies(&[span("a", Some("e")), span("f", None)]), "a gap");
    }

    #[test]
    fn what_was_read_of_the_graph_goes_with_its_partitions() {
        use oleaph_graph::{Found, GlobalVertexId, GraphRead, Roster, Vgp};
        let looking = |vgp| {
            let vertex = GlobalVertexId::new(Vgp::new(vgp), 1.into());
            GraphRead::Labels(vertex)
        };
        let scouting = |vgps: &[u32]| {
            let mut scout = Scout::new(Settling::Around);
            for vgp in vgps {
                scout.looked(looking(*vgp), Ok(Found::Labels(Vec::new())));
            }
            scout
        };
        let both = scouting(&[1, 9000]);
        let at = crate::group::beside(Vgp::new(8192)).to_vec();
        let left = held([Span::new("", End::Before(at.clone())).unwrap()]);
        let right = held([Span::new(at, End::Unbounded).unwrap()]);
        assert_eq!(both.within(&left), scouting(&[1]));
        assert_eq!(both.within(&right), scouting(&[9000]));
        assert!(!both.lies_in(&left) && !both.lies_in(&right));
        assert!(scouting(&[1]).lies_in(&left));
        let listing = |pages: &[(u32, u32)]| {
            let mut scout = Scout::default();
            for (first, last) in pages {
                let page = Roster::new(None, Vgp::new(*first)..=Vgp::new(*last), 9);
                scout.listed(page, Vec::new());
            }
            scout
        };
        let apart = listing(&[(0, 8191), (8192, 9000)]);
        assert_eq!(apart.within(&left), listing(&[(0, 8191)]));
        assert_eq!(apart.within(&right), listing(&[(8192, 9000)]));
        let page = |first, last| Roster::new(None, Vgp::new(first)..=Vgp::new(last), 9);
        assert!(apart.has_listed(&page(0, 8191)));
        assert!(!apart.has_listed(&page(9001, 9001)), "none listed that");
        let shards = [&left, &right];
        assert!(apart.lists_in_one(&shards));
        assert!(!apart.lists_in_one(&[&left]), "one of neither");
        assert!(!listing(&[(0, 9000)]).lists_in_one(&shards));
        let mut out = Vec::new();
        both.encode(&mut out).unwrap();
        assert_eq!(decoded(&out), Ok(both));
    }

    #[test]
    fn keys_beside_the_graph_that_were_not_read_are_all_named() {
        let mut scout = Scout::default();
        scout.read(b"b".to_vec(), Some(b"1".to_vec()));
        let keys =
            |keys: &[&str]| -> Vec<Vec<u8>> { keys.iter().map(|key| (*key).into()).collect() };
        let lacks = scout.beside(&keys(&["c", "b", "a", "c"]));
        assert_eq!(lacks, Err(Missing::Keys(keys(&["c", "a"]))), "each once");
        scout.read(b"a".to_vec(), None);
        let found = scout.beside(&keys(&["a", "b"]));
        let one = (b"1".to_vec(), Lifetime::Lasting);
        assert_eq!(found, Ok(vec![None, Some(one)]));
    }

    #[test]
    fn spans_beside_the_graph_that_were_not_read_are_all_named() {
        let mut scout = Scout::default();
        scout.scanned(&span("c", Some("e")), entries(&["c", "d"]));
        scout.scanned(&span("g", Some("h")), entries(&["g"]));
        let spans = [span("b", Some("i")), span("k", Some("l"))];
        let asked = spans.each_ref().map(|span| Window::from(span.clone()));
        let gaps = [("b", "c"), ("e", "g"), ("h", "i"), ("k", "l")];
        let gaps = gaps.map(|(from, to)| span(from, Some(to)));
        assert_eq!(
            scout.windows(&asked, 0),
            Err(lacks(gaps.clone())),
            "whatever is held in between"
        );
        for gap in &gaps {
            scout.scanned(gap, entries(&[]));
        }
        scout.scanned(&spans[1], entries(&["k"]));
        let found = vec![entries(&["c", "d", "g"]), entries(&["k"])];
        assert_eq!(scout.windows(&asked, 4), Ok(Some(found)));
        assert_eq!(scout.windows(&asked, 3), Ok(None), "one too many");
    }

    #[test]
    fn a_window_asks_only_for_what_comes_next_of_it() {
        let asked = |order, most| Window::new(span("b", Some("i")), order, Limit::entries(most));
        let next = |from: &str, to: &str, order, most| {
            let limit = Limit::entries(most);
            Err(Missing::Windows(vec![Window::new(
                span(from, Some(to)),
                order,
                limit,
            )]))
        };
        let read = |scout: &mut Scout, order, most| {
            let window = asked(order, most);
            scout.windows(&[window.clone(), window], 9)
        };
        let twice = |keys: &[&str]| Ok(Some(vec![entries(keys); 2]));
        let (up, down) = (Order::Ascending, Order::Descending);
        let mut scout = Scout::default();
        assert_eq!(read(&mut scout, up, 2), next("b", "i", up, 2));
        scout.scanned(&span("a", Some("d")), entries(&["a", "c"]));
        scout.scanned(&span("e", Some("f")), entries(&["e"]));
        scout.scanned(&span("g", Some("z")), entries(&["g", "h", "i"]));
        assert_eq!(read(&mut scout, up, 1), twice(&["c"]));
        assert_eq!(read(&mut scout, down, 1), twice(&["h"]));
        assert_eq!(read(&mut scout, down, 2), twice(&["h", "g"]));
        assert_eq!(read(&mut scout, up, 3), next("d", "e", up, 2));
        assert_eq!(read(&mut scout, down, 3), next("f", "g", down, 1));
        scout.scanned(&span("d", Some("e")), entries(&["d"]));
        scout.scanned(&span("f", Some("g")), entries(&[]));
        assert_eq!(read(&mut scout, down, 4), twice(&["h", "g", "e", "d"]));
        assert_eq!(read(&mut scout, up, 9), Ok(None), "ten between them");
        scout.scanned(&span("m", None), entries(&[]));
        let last = Window::new(span("k", None), down, Limit::entries(1));
        assert_eq!(scout.windows(&[last], 9), Ok(Some(vec![entries(&[])])));
    }

    #[test]
    fn a_call_another_came_before_settles_around() {
        let after = |settling, abort| Settling::after(Some((settling, &abort)));
        let first = Settling::after(None);
        assert_eq!(first, Settling::Beside);
        assert_eq!(after(first, Abort::Reinstalled), first);
        let again = after(first, Abort::Redrawn);
        assert_eq!(again, Settling::Around);
        assert_eq!(after(again, Abort::Reinstalled), again, "from then on");
    }

    #[test]
    fn vertices_go_near_their_neighbors_until_the_call_is_refused() {
        use oleaph_graph::{Opening, Place, Vgp};
        let [near, close] = [Vgp::new(3), Vgp::new(9)];
        let place = Place::near([near], close);
        let settled = |settling: Settling| settling.settle(place.clone());
        assert_eq!(settled(Settling::Beside), place);
        assert_eq!(settled(Settling::Apart), place);
        assert_eq!(settled(Settling::Around), Place::from(close));
        let opening = [Settling::Beside, Settling::Apart, Settling::Around].map(Settling::opening);
        assert_eq!(opening, [Opening::One, Opening::Many, Opening::Many]);
    }

    #[test]
    fn only_the_one_encoding_of_a_scout_decodes() {
        let key = |key: &str| {
            let mut out = 1_u32.to_le_bytes().to_vec();
            out.extend_from_slice(key.as_bytes());
            out
        };
        let count = |count: u32| count.to_le_bytes().to_vec();
        let spanned = |start: &str, end: &str, held: &[&str]| {
            let mut out = Vec::new();
            span(start, Some(end)).encode(&mut out).unwrap();
            out.extend(count(u32::try_from(held.len()).unwrap()));
            for name in held {
                out.extend([key(name), key("1")].concat());
            }
            out
        };
        // No keys or spans, or nothing of the graph.
        let none = || count(0);
        let ungraphed = || [none(), none()].concat();
        assert_eq!(decoded(&[3]), Err(DecodeError::Tag(3)), "nowhere");
        let decoded = |past: &[u8]| decoded(&[&[BESIDE], past].concat());
        let twice = [count(2), key("a"), vec![0], key("a"), vec![0], none()];
        assert_eq!(decoded(&twice.concat()), Err(DecodeError::Invalid));
        let tagged = [count(1), key("a"), vec![2], none()];
        assert_eq!(decoded(&tagged.concat()), Err(DecodeError::Tag(2)));
        let within = [
            count(1),
            key("b"),
            vec![0],
            count(1),
            spanned("a", "c", &[]),
            none(),
        ];
        assert_eq!(decoded(&within.concat()), Err(DecodeError::Invalid));
        let beside = [
            count(1),
            key("c"),
            vec![0],
            count(1),
            spanned("a", "c", &[]),
            ungraphed(),
        ];
        assert!(decoded(&beside.concat()).is_ok());
        let one = |held: &[&str]| {
            decoded(&[none(), count(1), spanned("a", "c", held), ungraphed()].concat())
        };
        assert!(one(&["a", "b"]).is_ok());
        assert_eq!(one(&["b", "b"]), Err(DecodeError::Invalid), "twice");
        assert_eq!(one(&["c"]), Err(DecodeError::Invalid), "outside");
        let two = |start: &str| {
            let spans = [spanned("a", "c", &[]), spanned(start, "f", &[])].concat();
            decoded(&[none(), count(2), spans, ungraphed()].concat())
        };
        assert!(two("d").is_ok());
        assert_eq!(two("c"), Err(DecodeError::Invalid), "they touch");
    }

    fn key() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(b'a'..b'e', 0..3)
    }

    proptest! {
        /// Whatever is read, in whatever order, answers as the keys
        /// themselves do, and round-trips.
        #[test]
        fn a_scout_answers_as_the_keys_do(
            held in prop::collection::btree_map(key(), prop::collection::vec(any::<u8>(), 0..3), 0..8),
            reads in prop::collection::vec((key(), prop::option::of(key())), 0..8),
        ) {
            let mut scout = Scout::default();
            let mut truth: std::collections::BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)> = held
                .iter()
                .map(|(key, value)| (key.clone(), (value.clone(), Lifetime::Lasting)))
                .collect();
            for (start, end) in &reads {
                if let Some(end) = end {
                    let (from, to) = (Included(start.as_slice()), Excluded(end.as_slice()));
                    if let Err(Missing::Windows(lacks)) = scout.keys_between(from, to) {
                        for asked in lacks {
                            let asked = asked.span();
                            let within = held.iter().filter(|(key, _)| asked.contains(key));
                            let entries = within.map(|(key, value)| (key.clone(), value.clone()));
                            scout.scanned(asked, entries.collect());
                        }
                    }
                    prop_assert_eq!(scout.keys_between(from, to).unwrap(), truth.keys_between(from, to).unwrap());
                } else {
                    if let Err(Missing::Keys(asked)) = scout.held(start) {
                        for key in asked {
                            let value = held.get(&key).cloned();
                            scout.read(key, value);
                        }
                    }
                    prop_assert_eq!(scout.held(start).unwrap(), truth.held(start).unwrap());
                }
            }
            let mut out = Vec::new();
            scout.encode(&mut out).unwrap();
            prop_assert_eq!(decoded(&out), Ok(scout));
        }
    }
}
