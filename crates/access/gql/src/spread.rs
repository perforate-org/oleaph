//! Carrying out a plan where the graph is: rows go to the parts of it that
//! hold what they want next, and come back only when no part can take them
//! on.

pub(crate) mod apart;
pub(crate) mod asked;
pub(crate) mod bulletin;
pub(crate) mod carried;
mod details;
pub(crate) mod fragment;
pub(crate) mod list;
pub(crate) mod question;
mod returned;
pub(crate) mod shown;
pub(crate) mod tallied;
pub(crate) mod viewed;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::future::{Future, ready};
use std::marker::PhantomData;
use std::sync::OnceLock;

use futures_util::future::BoxFuture;
use lara_graph::NodeLabel;
use oleaph_graph::{Ask, GlobalVertexId, Refusal, Vgp};
use oleaph_shares::Lease;

use crate::catalog::index::entry::Stretch;
use crate::catalog::index::scoring::{Scored, Scoring};
use crate::plan::{Around, Step};
use crate::row::Row;
use crate::run::facts::afar::Afar;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::graph::{Graph, Listing, Page, Paged, RecordOf};
use crate::run::group::wanted::{Kept, Wanted};
use crate::run::{Broken, Run, Within, within_bounds};
use crate::spread::apart::Apart;
use crate::spread::asked::Asked;
use crate::spread::carried::{Carried, Placed, Standing};
use crate::spread::fragment::{Fragment, advance};
use crate::spread::list::Place;
use crate::spread::question::Question;
use crate::spread::tallied::Tallied;
use crate::spread::viewed::Viewed;

/// A graph in parts, each of which can carry out part of a query.
pub trait Parted: Graph {
    /// Has each part take the rows of `fragment` that want it
    /// ([`Fragment::divided`], [`Going::go`](crate::Going::go)), all as of the moment
    /// that the graph is read as of, and puts together where they came to.
    fn carry(
        &self,
        fragment: Fragment,
    ) -> impl Future<Output = Result<Carried, Self::Error>> + Send;

    /// Has the one part that is the whole graph answer `question`
    /// ([`Posed::answer`](crate::Posed::answer)), as of that moment too;
    /// `None` when no part is.
    fn answer(
        &self,
        _question: Question,
    ) -> impl Future<Output = Result<Option<Carried>, Self::Error>> + Send {
        ready(Ok(None))
    }
}

impl<G: Parted> Parted for Viewed<'_, G> {
    /// Each part is told what is seen, so that it takes rows as far as it
    /// would for whoever sees all. What it would have to look for elsewhere to
    /// know what is hidden, it is told too, if that is not much.
    async fn carry(&self, fragment: Fragment) -> Result<Carried, G::Error> {
        if let Err(broken) = self.approach().await {
            self.unsure(broken)?;
        }
        let fragment = fragment.seen_as(self.visible().clone());
        self.whole().carry(fragment).await
    }

    async fn answer(&self, question: Question) -> Result<Option<Carried>, G::Error> {
        if let Err(broken) = self.approach().await {
            self.unsure(broken)?;
        }
        let question = question.seen_as(self.visible().clone());
        self.whole().answer(question).await
    }
}

impl<G: Parted> Parted for Tallied<'_, G> {
    /// Each part counts what it reads.
    async fn carry(&self, fragment: Fragment) -> Result<Carried, G::Error> {
        let carried = self.whole().carry(fragment).await?;
        self.add(carried.read());
        Ok(carried)
    }

    async fn answer(&self, question: Question) -> Result<Option<Carried>, G::Error> {
        let answer = self.whole().answer(question).await?;
        self.add(answer.as_ref().map_or(0, Carried::read));
        Ok(answer)
    }
}

/// A part of a graph that holds nothing of it: a row goes on in it for as
/// long as it reads nothing, and then says what it wants.
struct Nowhere<E>(PhantomData<fn() -> E>);

/// Nothing, or where the first of `wanted` is.
fn nothing<T, E>(mut wanted: impl Iterator<Item = Vgp>) -> Result<Vec<T>, Apart<E>> {
    wanted
        .next()
        .map_or_else(|| Ok(Vec::new()), |vgp| Err(Apart::Elsewhere(vgp)))
}

impl<E: Error + Send> Graph for Nowhere<E> {
    type Error = Apart<E>;

    fn has(&self, _vgp: Vgp) -> bool {
        false
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Apart<E>> {
        nothing(asks.iter().map(|ask| ask.read().vgp()))
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Apart<E>> {
        nothing(records.iter().map(RecordOf::vgp))
    }

    async fn vertices(&self, _label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Apart<E>> {
        Err(Apart::Everywhere)
    }

    async fn listing(&self, _stretches: &[Stretch]) -> Result<Listing, Apart<E>> {
        Err(Apart::Everywhere)
    }

    async fn scored(&self, _scorings: &[Scoring]) -> Result<Vec<Scored>, Apart<E>> {
        Err(Apart::Everywhere)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Apart<E>> {
        pages.first().map_or_else(
            || Ok(Vec::new()),
            |page| Err(Apart::Elsewhere(page.partition)),
        )
    }
}

/// A query whose rows go where the graph is.
#[derive(Debug)]
pub(crate) struct Spread<'s, G> {
    graph: &'s G,
    asked: &'s Asked,
}

impl<'s, G: Parted> Spread<'s, G> {
    /// The query `asked` of `graph`.
    pub(crate) const fn new(graph: &'s G, asked: &'s Asked) -> Self {
        Self { graph, asked }
    }

    /// The last rows of the query, all of which one part of the graph found,
    /// if one is the whole graph and could; `run` hears what it told.
    pub(crate) async fn found(
        &self,
        run: &mut Run<'_, G>,
    ) -> Result<Option<Vec<Row>>, Broken<G::Error>> {
        let question = Question::new(self.asked.clone());
        let carried = self.graph.answer(question).await.map_err(Broken::Unread)?;
        let Some(mut carried) = carried else {
            return Ok(None);
        };
        heard(run, &mut carried)?;
        Ok(carried.into_done())
    }

    /// What the rows `began` come to after `steps`, those of the query in
    /// `list`, in the graph, which `run` reads.
    pub(crate) fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        list: Place,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        Box::pin(async move {
            let trip = self.trip(list, steps);
            let reached = Reached::new(began.clone());
            let reached = trip.on(run, reached, (steps.len(), &began)).await?;
            Ok(reached.rows)
        })
    }

    /// What rows that `reached` some step of `steps`, those of the query
    /// itself, come to before step `until`: up to there each goes by itself,
    /// or `reached` is where the query begins.
    pub(crate) async fn on(
        &self,
        run: &mut Run<'_, G>,
        steps: &[Step],
        reached: Reached,
        until: usize,
    ) -> Result<Reached, Broken<G::Error>> {
        let trip = self.trip(Place::default(), steps);
        Box::pin(trip.on(run, reached, (until, &[Row::default()]))).await
    }

    /// What `rows` come to at step `at` of `steps`, those of the query itself:
    /// one that finds something beside them, which it does `once` if it is
    /// the same for all.
    pub(crate) async fn beside(
        &self,
        run: &mut Run<'_, G>,
        (steps, at): (&[Step], usize),
        rows: Vec<Row>,
        once: &Once,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let list = Place::default();
        let inside = Inside {
            spread: self,
            list: &list,
            at: number(at),
        };
        let ahead = steps.get(at..).unwrap_or_default();
        let is_same = matches!(
            ahead.first(),
            Some(Step::Beside(beside)) if matches!(beside.around, Around::Nothing)
        );
        within_bounds(if is_same {
            let inside = AtOnce { inside, once };
            run.step(ahead, rows.into(), &[], &inside).await?
        } else {
            run.step(ahead, rows.into(), &[], &inside).await?
        })
    }

    const fn trip<'t>(&'t self, list: Place, steps: &'t [Step]) -> Trip<'t, G> {
        Trip {
            spread: self,
            list,
            steps,
        }
    }
}

/// Whether the order of rows is one that they were put in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Any,
    Kept,
}

/// Rows on their way through a list of steps.
#[derive(Debug, Clone)]
pub(crate) struct Reached {
    /// The step that they go through next.
    at: usize,
    rows: Vec<Row>,
    order: Order,
}

impl Reached {
    /// `rows` before the first step.
    pub(crate) const fn new(rows: Vec<Row>) -> Self {
        Self {
            at: 0,
            rows,
            order: Order::Any,
        }
    }

    /// The step that they go through next.
    pub(crate) const fn at(&self) -> usize {
        self.at
    }

    /// The rows, which it has no longer.
    pub(crate) fn take(&mut self) -> Vec<Row> {
        std::mem::take(&mut self.rows)
    }

    /// `rows`, some of these or made of these, before step `at`.
    pub(crate) const fn with(&self, at: usize, rows: Vec<Row>) -> Self {
        Self {
            at,
            rows,
            order: self.order,
        }
    }
}

/// A step of a query whose rows go where the graph is.
struct Inside<'s, G> {
    spread: &'s Spread<'s, G>,
    /// The list it is in, and its place there.
    list: &'s Place,
    at: u32,
}

impl<G: Parted> Within<G> for Inside<'_, G> {
    fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        nth: u32,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        let list = self.list.within(self.at, nth);
        self.spread.steps(run, list, steps, began)
    }
}

/// What was found for all rows, once it was.
#[derive(Debug, Default)]
pub(crate) struct Once(OnceLock<(Vec<Row>, Lease)>);

/// The same step, whose first list of steps is taken once.
struct AtOnce<'s, G> {
    inside: Inside<'s, G>,
    once: &'s Once,
}

impl<G: Parted> Within<G> for AtOnce<'_, G> {
    fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        nth: u32,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        if nth != 0 {
            return self.inside.steps(run, nth, steps, began);
        }
        Box::pin(async move {
            if let Some((found, _)) = self.once.0.get() {
                return Ok(found.clone());
            }
            let found = self.inside.steps(run, nth, steps, began).await?;
            let lease = run.take(Weigh::weigh_all(&found))?;
            // Nobody else asks at the same time.
            let _set = self.once.0.set((found.clone(), lease));
            Ok(found)
        })
    }
}

/// Rows by what they wait for.
#[derive(Default)]
struct Sorted {
    done: Vec<Row>,
    wanting: Vec<(Vgp, Placed)>,
    /// Those that want the whole graph, by the step they are at.
    whole: BTreeMap<u32, Vec<Placed>>,
    left: Vec<Placed>,
}

impl Sorted {
    fn add(&mut self, carried: Carried) {
        for (standing, placed) in carried.into_rows() {
            match standing {
                Standing::Done => self.done.push(placed.row),
                Standing::Wanting(vgp) => self.wanting.push((vgp, placed)),
                Standing::Whole => self.whole.entry(placed.step).or_default().push(placed),
                Standing::Left => self.left.push(placed),
            }
        }
    }
}

/// A list of steps, those that rows take each by itself taken wherever the
/// graph is.
struct Trip<'t, G> {
    spread: &'t Spread<'t, G>,
    list: Place,
    steps: &'t [Step],
}

impl<G: Parted> Trip<'_, G> {
    /// What the rows that `reached` some step come to before step `until`, or
    /// the first after it that wants them all. The list began with the rows
    /// `began`.
    async fn on(
        &self,
        run: &mut Run<'_, G>,
        reached: Reached,
        (until, began): (usize, &[Row]),
    ) -> Result<Reached, Broken<G::Error>> {
        let Reached {
            mut at,
            mut rows,
            mut order,
        } = reached;
        while let Some(step) = self.steps.get(at).filter(|_| at < until) {
            // Rows lose their order on their way through the parts, and
            // that of new ones may be the answer's.
            let is_kept = order == Order::Kept && step.keeps_order();
            let alone = if is_kept { 0 } else { self.alone(at) };
            rows = if alone == 0 {
                self.here(run, at, rows, began).await?
            } else {
                self.go(run, at, rows).await?
            };
            order = if is_kept || step.sorts() {
                Order::Kept
            } else {
                Order::Any
            };
            at = at.saturating_add(alone.max(1));
        }
        Ok(Reached { at, rows, order })
    }

    /// How many steps from `at` on rows take each by itself.
    fn alone(&self, at: usize) -> usize {
        let ahead = self.steps.iter().skip(at);
        ahead.take_while(|step| step.is_by_row()).count()
    }

    /// What `rows` come to from step `at` on, up to the first that wants
    /// them all.
    async fn go(
        &self,
        run: &mut Run<'_, G>,
        at: usize,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let first = number(at);
        let rows = rows.into_iter();
        let mut ahead: Vec<_> = rows.map(|row| Placed::new(first, row)).collect();
        let after = self.steps.get(at.saturating_add(self.alone(at))..);
        let wanted = Wanted::by(after.unwrap_or_default());
        let mut at_once = wanted.at_once();
        let mut done = Kept::new(wanted, run.gather());
        let mut afar = Afar::default();
        while let [_, ..] = ahead.as_slice() {
            if done.is_met() {
                break;
            }
            let mut sorted = Sorted::default();
            let nowhere = Nowhere(PhantomData);
            let here = advance(run.apart(&nowhere), self.steps, ahead);
            sorted.add(here.await.map_err(Broken::Unread)?);
            let mut wanting = std::mem::take(&mut sorted.wanting);
            sorted.wanting = wanting.split_off(at_once.get().min(wanting.len()));
            if !wanting.is_empty() {
                at_once = at_once.saturating_add(at_once.get());
                let mut carried = self.carry(wanting, &afar).await?;
                heard(run, &mut carried)?;
                afar.extend(carried.take_afar());
                sorted.add(carried);
            }
            done.add(sorted.done)?;
            ahead = sorted.left;
            ahead.extend(sorted.wanting.into_iter().map(|(_, placed)| placed));
            for (step, torn) in sorted.whole {
                let next = step.saturating_add(1);
                let place = usize::try_from(step).unwrap_or(usize::MAX);
                let torn = paid(run, torn).await?;
                let found = self.here(run, place, torn, &[]).await?.into_iter();
                ahead.extend(found.map(|row| Placed::new(next, row)));
            }
            ahead = within_bounds(ahead)?;
            let _fits = run.take(Weigh::weigh_all(ahead.iter().map(|placed| &placed.row)))?;
        }
        Ok(done.finish())
    }

    /// Where the parts of the graph take `wanting`: some of them further,
    /// or they would be sent for good. They hear what is known `afar`.
    async fn carry(
        &self,
        wanting: Vec<(Vgp, Placed)>,
        afar: &Afar,
    ) -> Result<Carried, Broken<G::Error>> {
        let fragment = Fragment::new(
            self.spread.asked.clone(),
            self.list.clone(),
            wanting,
            afar.clone(),
        );
        let sent = fragment.mark();
        let carried = self
            .spread
            .graph
            .carry(fragment)
            .await
            .map_err(Broken::Unread)?;
        if carried.mark() == Some(sent) {
            Err(Broken::Lost)
        } else {
            Ok(carried)
        }
    }

    /// What `rows` come to after step `at`, of a query that began with
    /// `began`: the graph is read from here, but by the steps within it.
    async fn here(
        &self,
        run: &mut Run<'_, G>,
        at: usize,
        rows: Vec<Row>,
        began: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let ahead = self.steps.get(at..).unwrap_or_default();
        let inside = Inside {
            spread: self.spread,
            list: &self.list,
            at: number(at),
        };
        within_bounds(run.step(ahead, rows.into(), began, &inside).await?)
    }
}

/// Has `run` hear what `carried` tells of the graph.
fn heard<G: Graph>(run: &mut Run<'_, G>, carried: &mut Carried) -> Result<(), Broken<G::Error>> {
    run.known().meet(carried.indexes());
    let (labels, records) = carried.take_details().into_parts();
    run.known().hear(labels, records)
}

/// Those of `rows` that owe nothing, or a vertex that is there.
async fn paid<G: Graph>(
    run: &mut Run<'_, G>,
    rows: Vec<Placed>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let owed: BTreeSet<_> = rows.iter().filter_map(|placed| placed.owes).collect();
    let there = run.there(&owed).await?;
    let is_paid = |placed: &Placed| placed.owes.is_none_or(|vertex| there.contains(&vertex));
    let paid = rows.into_iter().filter(is_paid);
    Ok(paid.map(|placed| placed.row).collect())
}

/// The number of the step `at`, as rows on their way have it.
fn number(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::marker::PhantomData;

    use futures_util::FutureExt as _;
    use lara_graph::NodeLabel;
    use leaph_gql::Value;
    use oleaph_graph::{Ask, Failure, Found, GlobalVertexId, Refusal};

    use super::{Apart, Nowhere, Placed, paid};
    use crate::catalog::index::entry::Stretch;
    use crate::catalog::layout::Layouts;
    use crate::catalog::mark::Mark;
    use crate::plan::Slot;
    use crate::row::Row;
    use crate::run::Run;
    use crate::run::graph::{Graph, Listing, Page, Paged, RecordOf};

    /// A graph of one vertex.
    #[derive(Debug)]
    struct Alone(GlobalVertexId);

    impl Graph for Alone {
        type Error = Infallible;

        async fn read<A: Ask + Send + Sync>(
            &self,
            asks: &[A],
        ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
            let found = |ask: &A| {
                let read = ask.read();
                let is_there = read.vertex() == Some(self.0);
                let found = is_there.then(|| A::found(Found::nothing(&read)).unwrap());
                found.ok_or_else(|| Refusal::Failed {
                    vgp: read.vgp(),
                    failure: Failure::Missing,
                })
            };
            Ok(asks.iter().map(found).collect())
        }

        async fn records(&self, _: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
            Ok(Vec::new())
        }

        async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
            Ok(vec![self.0])
        }

        async fn listing(&self, _: &[Stretch]) -> Result<Listing, Infallible> {
            Ok(Listing {
                mark: Mark::default(),
                entries: Vec::new(),
            })
        }

        async fn paged(&self, _: &[Page]) -> Result<Vec<Paged>, Infallible> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn a_row_that_owes_a_vertex_that_is_not_there_is_none() {
        let [here, gone] = [1, 2].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let row = |held| Row::of([(Slot::FIRST, Value::Int64(held))]);
        let rows = [(1, None), (2, Some(gone)), (3, Some(here))];
        let rows = rows.map(|(held, owes)| Placed {
            step: 0,
            owes,
            row: row(held),
        });
        let graph = Alone(here);
        let mut run = Run::new(&graph, Layouts::default());
        let paid = paid(&mut run, rows.to_vec()).now_or_never().unwrap();
        assert_eq!(paid.unwrap(), [row(1), row(3)]);
    }

    #[test]
    fn a_part_that_holds_nothing_says_where_a_record_is() {
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let read = |of: &[RecordOf]| nowhere.records(of).now_or_never().unwrap();
        let wanted = read(&[RecordOf::vertex(vertex)]);
        assert!(
            matches!(wanted, Err(Apart::Elsewhere(vgp)) if vgp == vertex.vgp()),
            "{wanted:?}"
        );
        assert_eq!(read(&[]).unwrap(), [], "of none");
    }
}
