//! A whole query, answered in the shard that holds all of its space.

use std::sync::Arc;

use futures_util::FutureExt as _;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_gql::{
    Apart, Carried, Distance, Effort, Graph, Listing, Mark, Page, Paged, Posed, Question, RecordOf,
    Stretch, Told,
};
use oleaph_graph::{Ask, Fans, GlobalVertexId, Refusal, Vgp};
use oleaph_shard::Source;
use oleaph_storage::group::roster;
use oleaph_storage::{Keys, Order};

use super::part::{Part, Unread};
use super::rows::unfit;
use super::{Blind, Sight};

/// How many rows the steps of a query take and make, all counted together,
/// while the shard does nothing else, and how many vertices or entries it
/// lists at once: about a millisecond's worth.
const MOST_AT_ONCE: usize = 1 << 13;

/// The same where a query has a thread of its own, but no copy of the state:
/// the shard's writes wait for it.
const MOST_IN_STATE: usize = 1 << 16;

/// What became of a query in one turn.
pub(super) enum Begun {
    Answered(Sight),
    /// It takes longer than a turn.
    Long(Arc<Posed>),
}

/// The answer to the question that `bytes` are in `part`, if a turn is
/// enough for that.
pub(super) fn begin<M: Keys>(part: &Part<'_, M>, bytes: &[u8]) -> Result<Begun, Blind<M::Error>> {
    let question = Question::decode(bytes).map_err(|error| unfit(&error))?;
    if !part.holds_graph() {
        return Err(Blind::Elsewhere);
    }
    let posed = Posed::new(question).map_err(|error| unfit(&error))?;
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

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Self::Error> {
        let listed = roster(label).whole(self.most, |roster| self.part.list(roster))?;
        Ok(listed.ok_or(Unread::TooMuch)?)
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
    use lara_graph::NodeLabel;
    use oleaph_gql::Graph as _;
    use oleaph_graph::{Answer, Applied as Changed, Change, Vgp};
    use oleaph_shard::{Applied, ShardState};
    use oleaph_storage::{Command, Deadline, Outcome, Sure as _, Version};

    use super::super::part::Part;
    use super::Whole;

    #[test]
    fn the_whole_graph_tells_of_many_vertices_at_once_which_carry_a_label() {
        let mut state = ShardState::default();
        let now = Deadline::from_millis(10);
        let label = NodeLabel::new(0);
        let vertices = [(1, vec![label]), (2, Vec::new()), (3, vec![label])].map(|(at, labels)| {
            let vgp = Vgp::new(7);
            let command = Command::Graph(Change::AddNode { vgp, labels });
            let applied = state.apply_noting(Version::new(at), now, command, |_| {});
            match applied.sure() {
                Applied::Data(Outcome::Graphed {
                    answer: Answer::Applied(Changed::Added(vertex)),
                    ..
                }) => vertex,
                applied => panic!("a vertex is added: {applied:?}"),
            }
        });
        let later = Command::Kv(oleaph_storage::WriteBatch::new());
        let after = Deadline::from_millis(20);
        let _later = state
            .apply_noting(Version::new(4), after, later, |_| {})
            .sure();
        let part = Part::new((&state).into(), now);
        let whole = Whole {
            part: &part,
            most: 9,
        };
        let carry = whole.labeled(&vertices, label).now_or_never().unwrap();
        assert_eq!(carry.unwrap(), Some(vec![true, false, true]));
    }
}
