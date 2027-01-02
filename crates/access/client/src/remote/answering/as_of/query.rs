//! A whole query, answered in the shard that holds all of its space.

use std::sync::Arc;

use futures_util::FutureExt as _;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_gql::{
    Apart, Carried, Distance, Effort, Graph, Listing, Mark, Page, Paged, Posed, Question, RecordOf,
    Room, Stretch, Told,
};
use oleaph_graph::{Ask, Bounds, Fans, GlobalVertexId, Refusal, Vgp};
use oleaph_shard::Source;
use oleaph_storage::group::roster;
use oleaph_storage::{Keys, Order};

use super::part::{Part, Unread};
use super::rows::unfit;
use super::{Blind, Sight};

/// How many rows the steps of a query take and make, all counted together,
/// while the shard does nothing else, and how many vertices or entries it
/// lists at once: about a millisecond's worth.
const MOST_AT_ONCE: usize = 8_192;

/// The same where a query has a thread of its own, but no copy of the state:
/// the shard's writes wait for it.
const MOST_IN_STATE: usize = 65_536;

/// What became of a query in one turn.
pub(super) enum Begun {
    Answered(Sight),
    /// It takes longer than a turn.
    Long(Arc<Posed>),
}

/// The answer to the question that `bytes` are in `part`, if a turn is
/// enough for that. It takes its memory of `room`.
pub(super) fn begin<M: Keys>(
    part: &Part<'_, M>,
    bytes: &[u8],
    room: Room,
) -> Result<Begun, Blind<M::Error>> {
    let question = Question::decode(bytes).map_err(|error| unfit(&error))?;
    if !part.holds_graph() {
        return Err(Blind::Elsewhere);
    }
    let posed = Posed::new(question).map_err(|error| unfit(&error))?;
    let posed = posed.in_room(room);
    Ok(match answer(part, &posed, Some(MOST_AT_ONCE))? {
        Told::Answered(carried) => Begun::Answered(sight(&carried)?),
        Told::TooMuch => Begun::Long(Arc::new(posed)),
    })
}

/// The answer to `posed` in `part`, which it has for longer: as much as it
/// takes, of a copy of the state.
pub(super) fn long<M: Keys>(part: &Part<'_, M>, posed: &Posed) -> Result<Sight, Blind<M::Error>> {
    if !part.holds_graph() {
        return Err(Blind::Elsewhere);
    }
    let most = match part.source() {
        Source::Copy => None,
        Source::State | _ => Some(MOST_IN_STATE),
    };
    match answer(part, posed, most)? {
        Told::Answered(carried) => sight(&carried),
        Told::TooMuch => sight(&Carried::declined()),
    }
}

/// `carried`, as it is sent.
fn sight<E>(carried: &Carried) -> Result<Sight, Blind<E>> {
    let bytes = carried.encode().map_err(|error| unfit(&error))?;
    Ok(Sight::Rows(bytes))
}

/// What `posed` comes to in `part`, for no more than `most` rows.
fn answer<M: Keys>(
    part: &Part<'_, M>,
    posed: &Posed,
    most: Option<usize>,
) -> Result<Told, Blind<M::Error>> {
    let effort = most.map_or(Effort::ANY, Effort::rows);
    let whole = Whole {
        part,
        most: most.unwrap_or(usize::MAX),
    };
    // The part is at hand, so nothing here waits.
    let told = posed.answer(&whole, effort).now_or_never();
    match told.ok_or_else(|| unfit(&"the query waits for something"))? {
        Err(Unread::TooMuch) => Ok(Told::TooMuch),
        told => Ok(told?),
    }
}

/// An entry of an index.
type Entry = (Vec<u8>, Vec<u8>);

/// All of a space's graph, in one shard.
struct Whole<'p, 's, M> {
    part: &'p Part<'s, M>,
    /// How many vertices or entries it lists at once.
    most: usize,
}

impl<M: Keys> Whole<'_, '_, M> {
    /// The entries of the indexes in `stretch`.
    fn entries(&self, stretch: &Stretch) -> Result<Vec<Entry>, Unread<M::Error>> {
        let most = u64::try_from(self.most).unwrap_or(u64::MAX);
        let one_more = most.saturating_add(1);
        let entries = self.part.within(stretch, Order::Ascending, one_more)?;
        if entries.len() > self.most {
            return Err(Unread::TooMuch);
        }
        Ok(entries)
    }

    /// The mark of the indexes under `key`.
    fn mark(&self, key: &[u8]) -> Result<Mark, Unread<M::Error>> {
        let mark = self.part.value(key)?;
        Mark::decode(mark.as_deref()).map_err(|_| Unread::Unlike)
    }
}

impl<M: Keys> Graph for Whole<'_, '_, M> {
    type Error = Apart<Unread<M::Error>>;

    const DISTANCE: Distance = Distance::Near;

    fn has(&self, _vgp: Vgp) -> bool {
        true
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Self::Error> {
        Ok(self.part.answers(asks)?)
    }

    async fn fans(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Option<Fans>, Self::Error> {
        Ok(self.part.fans_of(vertices, (label, direction))?)
    }

    async fn degrees(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Option<Vec<u32>>, Self::Error> {
        Ok(self.part.degrees_of(vertices, (label, direction))?)
    }

    async fn labeled(
        &self,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
    ) -> Result<Option<Vec<bool>>, Self::Error> {
        Ok(Some(self.part.carry(vertices, label)?))
    }

    async fn see_records(
        &self,
        records: &[RecordOf],
        see: impl FnMut(usize, Option<&[u8]>) + Send,
    ) -> Result<(), Self::Error> {
        Ok(self.part.see_each(records, see)?)
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        self.part.records(records).await
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Self::Error> {
        self.part.records_within(records, most).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Self::Error> {
        let listed = roster(label).whole(self.most, |roster| self.part.list(roster))?;
        Ok(listed.ok_or(Unread::TooMuch)?)
    }

    async fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
    ) -> Result<Vec<GlobalVertexId>, Self::Error> {
        // It looks at each of them, however few it lists.
        let all = self.part.count_listed(&roster(Some(label)))?;
        if usize::try_from(all).map_or(true, |all| all > self.most) {
            return Err(Unread::TooMuch.into());
        }
        Ok(self.part.list_sifted(label, bounds)?)
    }

    async fn count(&self, label: Option<NodeLabel>) -> Result<u64, Self::Error> {
        Ok(self.part.count_listed(&roster(label))?)
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Self::Error> {
        let entries = stretches.iter().map(|stretch| self.entries(stretch));
        Ok(Listing {
            mark: self.mark(&Mark::read_key())?,
            entries: entries.collect::<Result<_, _>>()?,
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Self::Error> {
        self.part.paged(pages).await
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use lara_graph::{Direction, EdgeLabel, NodeLabel};
    use oleaph_gql::{Apart, Graph as _, Mark, Page, RecordOf, Stretch};
    use oleaph_graph::{
        Answer, AnyProperty, Applied as Changed, Bounds, Change, Ends, GlobalVertexId,
        PropertyValue, Vgp,
    };
    use oleaph_shard::{Applied, ShardState};
    use oleaph_storage::{Command, Deadline, Order, Outcome, Sure as _, Version, WriteBatch};

    use super::super::part::{Part, Unread};
    use super::Whole;

    const LABEL: NodeLabel = NodeLabel::new(0);
    const LEADS: EdgeLabel = EdgeLabel::new(0);
    /// What says which indexes there are.
    const MARK: [u8; 8] = [3, 0, 0, 0, 0, 0, 0, 0];
    const THEN: Deadline = Deadline::from_millis(10);

    /// Three vertices, of which the first and the last carry [`LABEL`], and
    /// the first leads to both others; the last has a record. The keys `a` and
    /// `b` lie beside them.
    fn held() -> (ShardState, [GlobalVertexId; 3]) {
        let mut state = ShardState::default();
        let mut versions = (1..).map(Version::new);
        let mut apply = |moment, command| {
            let version = versions.next().unwrap();
            state.apply_noting(version, moment, command, |_| {}).sure()
        };
        let vertices = [vec![LABEL], Vec::new(), vec![LABEL]].map(|labels| {
            let vgp = Vgp::new(7);
            let added = apply(THEN, Command::Graph(Change::AddNode { vgp, labels }));
            let Applied::Data(Outcome::Graphed {
                answer: Answer::Applied(Changed::Added(vertex)),
                ..
            }) = added
            else {
                panic!("a vertex is added: {added:?}");
            };
            vertex
        });
        let [first, second, last] = vertices;
        for to in [second, last] {
            let edge = Change::AddEdge(Ends::new(first, LEADS, to));
            let _added = apply(THEN, Command::Graph(edge));
        }
        let kept = WriteBatch::new().put("a", "1").put("b", "2");
        let kept = kept.put(Mark::read_key(), MARK);
        let kept = kept.put(RecordOf::vertex(last).key(), "record");
        let _kept = apply(THEN, Command::Kv(kept));
        let later = Deadline::from_millis(20);
        let _later = apply(later, Command::Kv(WriteBatch::new()));
        (state, vertices)
    }

    #[test]
    fn the_whole_graph_tells_of_many_vertices_at_once() {
        let (state, vertices) = held();
        let part = Part::new((&state).into(), THEN);
        let whole = Whole {
            part: &part,
            most: 9,
        };
        assert!(whole.has(Vgp::new(7)));
        let carry = whole.labeled(&vertices, LABEL).now_or_never().unwrap();
        assert_eq!(carry.unwrap(), Some(vec![true, false, true]));
        let degrees = whole.degrees(&vertices, LEADS, Direction::Outgoing);
        let degrees = degrees.now_or_never().unwrap();
        assert_eq!(degrees.unwrap(), Some(vec![2, 0, 0]));
        let fans = whole.fans(&vertices, LEADS, Direction::Outgoing);
        let fans = fans.now_or_never().unwrap().unwrap().unwrap();
        let [_, second, last] = vertices;
        assert_eq!(fans.each().map(<[_]>::len).collect::<Vec<_>>(), [2, 0, 0]);
        assert_eq!(fans.others(), [second, last]);
        let records = whole
            .records(&vertices.map(RecordOf::vertex))
            .now_or_never();
        let record = Some(b"record".to_vec());
        let found = vec![None, None, record];
        assert_eq!(records.unwrap().unwrap(), found);
        for (most, within) in [(5, None), (6, Some(found))] {
            let asked = vertices.map(RecordOf::vertex);
            let told = whole.records_within(&asked, most).now_or_never();
            assert_eq!(told.unwrap().unwrap(), within, "{most}");
        }
    }

    #[test]
    fn the_whole_graph_sifts_as_many_vertices_as_it_may_and_no_more() {
        let (mut state, [first, _, last]) = held();
        let size = AnyProperty::new(5);
        let value = |value: u32| PropertyValue::of(&value).unwrap();
        let set = Change::SetProperty {
            vertex: first,
            property: size,
            value: value(3),
        };
        let later = Deadline::from_millis(30);
        // Only what is before the last change is settled.
        for (version, moment, command) in [
            (9, later, Command::Graph(set)),
            (
                10,
                Deadline::from_millis(40),
                Command::Kv(WriteBatch::new()),
            ),
        ] {
            let _done = state
                .apply_noting(Version::new(version), moment, command, |_| {})
                .sure();
        }
        let sifted = |moment, most| {
            let part = Part::new((&state).into(), moment);
            let whole = Whole { part: &part, most };
            let bounds = Bounds::new(size, value(4), value(5));
            whole.sifted(LABEL, &[bounds]).now_or_never().unwrap()
        };
        assert_eq!(sifted(later, 2).unwrap(), [last]);
        assert_eq!(sifted(THEN, 2).unwrap(), [first, last], "it had none");
        let more = sifted(later, 1);
        let is_too_much = matches!(more, Err(Apart::Unread(Unread::TooMuch)));
        assert!(is_too_much, "it looks at both: {more:?}");
    }

    #[test]
    fn the_whole_graph_lists_as_many_entries_as_it_may_and_no_more() {
        let (state, _) = held();
        let part = Part::new((&state).into(), THEN);
        let mut stretch = Stretch::default();
        stretch.start = b"a".to_vec();
        stretch.end = b"c".to_vec();
        let listing = |most| {
            let whole = Whole { part: &part, most };
            let listing = whole.listing(&[stretch.clone()]).now_or_never().unwrap();
            if let Ok(listing) = &listing {
                assert_eq!(listing.mark, Mark::decode(Some(&MARK)).unwrap());
            }
            listing.map(|listing| listing.entries)
        };
        let entry = |key: &str, value: &str| (key.into(), value.into());
        let page = Page {
            partition: Vgp::new(7),
            stretch: stretch.clone(),
            order: Order::Descending,
            most: 1,
        };
        let whole = Whole {
            part: &part,
            most: 9,
        };
        let paged = whole.paged(&[page]).now_or_never().unwrap().unwrap();
        let entries = paged.into_iter().map(|paged| paged.entries);
        assert_eq!(entries.collect::<Vec<_>>(), [[entry("b", "2")]]);
        assert_eq!(listing(2).unwrap(), [[entry("a", "1"), entry("b", "2")]]);
        let more = listing(1);
        let is_too_much = matches!(more, Err(Apart::Unread(Unread::TooMuch)));
        assert!(is_too_much, "{more:?}");
    }
}
