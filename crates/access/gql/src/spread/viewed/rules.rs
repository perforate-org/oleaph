//! Which rules hold of what, by a look at the graph as it is.
//!
//! What a rule asks is carried out as the steps of a query are, over all of the
//! graph: nobody's sight of it has to do with who is allowed what.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::{BoxFuture, try_join_all, try_join3};
use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use crate::catalog::index::readable::Readable;
use crate::catalog::index::{Carriers, Indexes};
use crate::catalog::permit::condition::{Comparison, Heading, Kept};
use crate::catalog::permit::rule::{Fact, Lead, Rule, RuleId, Rules, Way};
use crate::plan::expr::{Expr, Function, Labels, Property};
use crate::plan::looking::{self, Alike, Lookup};
use crate::plan::{Along, Hop, Landing, Reach, Slot, Step, Taken, Untold};
use crate::row::Row;
use crate::row::element::{Element, Owner};
use crate::run::facts::Facts;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};

/// The vertex or edge that a rule is asked of, the vertex its first edge leads
/// to, and the one its second does. Of an edge, these are the one that it
/// leaves and the one that it enters.
const START: Slot = Slot::FIRST;
const NEXT: Slot = START.next();
const LAST: Slot = NEXT.next();

/// To how many vertices a rule leads at most for all of them to be known.
const FEW: usize = 1 << 10;

/// What some rules are asked of, or hold of.
pub(crate) type Held = BTreeMap<RuleId, BTreeSet<Owner>>;

/// That `fact` is so of what is in `slot`.
fn is_so(fact: &Fact, slot: Slot) -> Expr {
    let property = || Property {
        name: "".into(),
        number: Some(fact.property()),
    };
    let meets = |kept: &Kept| {
        let there = Expr::Property(Box::new(Expr::Bound(slot)), property());
        let both = vec![there, Expr::Constant(kept.value())];
        Expr::Apply(Function::Meets(fact.comparison().op()), both)
    };
    let any = fact.any().iter().map(meets);
    let any = any.reduce(|one, other| Expr::Or(Box::new([one, other])));
    any.unwrap_or(Expr::Constant(Value::Bool(false)))
}

/// That each of `facts` is.
fn are_so(facts: &[Fact], slot: Slot) -> impl Iterator<Item = Expr> {
    facts.iter().map(move |fact| is_so(fact, slot))
}

/// That the vertex in `slot` carries `label`.
fn carries(label: NodeLabel, slot: Slot) -> Expr {
    Expr::Labeled(Box::new(Expr::Bound(slot)), Labels::Is(Some(label), None))
}

/// A hop along `way`, `heading` as it says, from one place to another.
const fn hop(way: Way, heading: Heading, (from, to): (Slot, Slot)) -> Step {
    Step::Hop(Hop {
        from,
        to: Landing::Fill(to),
        edge: None,
        along: match heading {
            Heading::Onward => Along::Out,
            Heading::Backward => Along::In,
            Heading::Either => Along::Either,
        },
        taken: Taken::Of(way.edge),
        reach: Reach::One,
        closing: Vec::new(),
        toward: None,
    })
}

/// The vertices that `rows` have in `slot`.
fn vertices(rows: &[Row], slot: Slot) -> BTreeSet<GlobalVertexId> {
    let vertices = rows.iter().filter_map(|row| row.held(slot).vertex());
    vertices.collect()
}

/// A row for each of `asked` that is an edge, with its ends.
fn between(asked: &BTreeSet<Owner>) -> Vec<Row> {
    let node = |vertex| Element::Node(vertex).into_value();
    let rows = asked.iter().filter_map(|owner| match owner {
        Owner::Node(_) => None,
        Owner::Edge(edge) => Some(Row::of([
            (START, Element::from(*owner).into_value()),
            (NEXT, node(edge.from())),
            (LAST, node(edge.to())),
        ])),
    });
    rows.collect()
}

/// A graph as it is, and some rules.
#[derive(Debug)]
pub(crate) struct Judge<'j, G> {
    graph: &'j G,
    /// What is known of it and was changed since, if anything was.
    facts: Option<&'j Facts>,
    rules: &'j Rules,
}

impl<'j, G: Graph> Judge<'j, G> {
    /// That of `graph`, of which `facts` are known, by the rules `of` what
    /// depends on them.
    pub(crate) fn new(
        (graph, facts): (&'j G, Option<&'j Facts>),
        of: &'j impl AsRef<Rules>,
    ) -> Self {
        Self {
            graph,
            facts,
            rules: of.as_ref(),
        }
    }

    /// What `rows` come to after `steps`. It is boxed, for whoever reads what is
    /// seen of a graph runs this somewhere within: the type of all that they
    /// wait for would be deeper than the compiler follows.
    fn after<'a>(
        &'a self,
        steps: &'a [Step],
        rows: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        Box::pin(async move {
            let layouts = self.rules.laid();
            let mut run = self.facts.map_or_else(
                || Run::new(self.graph, layouts.clone()),
                |facts| Run::resumed(self.graph, facts.clone()),
            );
            let rows = run.steps(steps, rows).await?;
            // Edges may go by another number, which the rules do not know of.
            if run.mark().is_some_and(|mark| layouts.are_older(mark)) {
                return Err(Fault::Unlaid.into());
            }
            Ok(rows)
        })
    }

    /// Of which of those that each rule is `asked` of it holds.
    pub(crate) fn held(&self, asked: Held) -> BoxFuture<'_, Result<Held, Broken<G::Error>>> {
        let asked = asked.into_iter().filter(|(_, of)| !of.is_empty());
        let each = asked.map(move |(id, of)| async move {
            let held = match self.rules.get(id) {
                Some(rule) => self.holds(rule, of).await?,
                None => BTreeSet::new(),
            };
            Ok::<_, Broken<G::Error>>((id, held))
        });
        Box::pin(async move { Ok(try_join_all(each).await?.into_iter().collect()) })
    }

    /// Those of `asked` of which `rule` holds.
    async fn holds(
        &self,
        rule: &Rule,
        asked: BTreeSet<Owner>,
    ) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
        let start = || -> Vec<_> {
            let value = |owner: &Owner| Element::from(*owner).into_value();
            let rows = asked.iter().map(|owner| Row::of([(START, value(owner))]));
            rows.collect()
        };
        let own = async {
            if rule.own().is_empty() {
                return Ok(None);
            }
            let filter = Step::Filter(are_so(rule.own(), START).collect());
            self.after(&[filter], start()).await.map(Some)
        };
        let lead = async {
            let Some(way) = rule.lead() else {
                return Ok(None);
            };
            self.leads(way, start()).await.map(Some)
        };
        let ends = async {
            if rule.ends().iter().all(Option::is_none) {
                return Ok(None);
            }
            let ends = rule.ends().iter().zip([NEXT, LAST]);
            let ends = ends.filter_map(|(end, slot)| Some((end.as_ref()?, slot)));
            let so = ends.flat_map(|(end, slot)| {
                let facts = are_so(&end.facts, slot);
                std::iter::once(carries(end.label, slot)).chain(facts)
            });
            self.after(&[Step::Filter(so.collect())], between(&asked))
                .await
                .map(Some)
        };
        let all = <[_; 3]>::from(try_join3(own, lead, ends).await?);
        let owners = |rows: Vec<Row>| -> BTreeSet<_> {
            let starts = rows.iter().flat_map(|row| row.held(START).elements());
            starts.filter_map(Element::owner).collect()
        };
        let held = all.into_iter().flatten().map(owners);
        Ok(held.fold(asked, |held, more| &held & &more))
    }

    /// Those of `rows` from which edges lead as `lead` says, some maybe more
    /// than once.
    async fn leads(&self, lead: &Lead, rows: Vec<Row>) -> Result<Vec<Row>, Broken<G::Error>> {
        let first = lead.first();
        let mut steps = vec![hop(first, first.heading, (START, NEXT))];
        if let Some(near) = lead.near() {
            let mut found = self.after(&steps, rows).await?;
            let is_near = |vertex: GlobalVertexId| near.contains(&vertex);
            found.retain(|row| row.held(NEXT).vertex().is_some_and(is_near));
            return Ok(found);
        }
        steps.push(Step::Filter(vec![carries(first.to, NEXT)]));
        let last = lead.then().map_or(NEXT, |then| {
            steps.push(hop(then, then.heading, (NEXT, LAST)));
            steps.push(Step::Filter(vec![carries(then.to, LAST)]));
            LAST
        });
        steps.push(Step::Filter(are_so(lead.last(), last).collect()));
        self.after(&steps, rows).await
    }

    /// For each rule by which edges are to lead somewhere, all the vertices to
    /// which the first may, where `indexes` tell of the last of them and there
    /// are only a few.
    pub(super) async fn near(
        &self,
        indexes: &Indexes,
    ) -> Result<Vec<(RuleId, BTreeSet<GlobalVertexId>)>, Broken<G::Error>> {
        let each = self.rules.iter().filter_map(|(id, rule)| {
            let lead = rule.lead().filter(|lead| lead.near().is_none())?;
            let look = Look::of(indexes, lead.last_way().to, lead.last())?;
            Some(async move {
                let near = self.nears(lead, look).await?;
                Ok::<_, Broken<G::Error>>((id, near))
            })
        });
        let each = try_join_all(each).await?.into_iter();
        let few = each.filter(|(_, near)| near.len() <= FEW);
        Ok(few.collect())
    }

    async fn nears(
        &self,
        lead: &Lead,
        Look { step, rows }: Look,
    ) -> Result<BTreeSet<GlobalVertexId>, Broken<G::Error>> {
        let mut last = vec![carries(lead.last_way().to, START)];
        last.extend(are_so(lead.last(), START));
        let mut steps = vec![step, Step::Filter(last)];
        let near = lead.then().map_or(START, |then| {
            steps.push(hop(then, then.heading.reversed(), (START, NEXT)));
            steps.push(Step::Filter(vec![carries(lead.first().to, NEXT)]));
            NEXT
        });
        Ok(vertices(&self.after(&steps, rows).await?, near))
    }

    /// All the vertices with `label` of which one of `rules` may hold, and
    /// maybe others; `None` where nothing tells of them but a look at all with
    /// the label.
    pub(super) async fn candidates(
        &self,
        indexes: Option<&Indexes>,
        label: NodeLabel,
        rules: &BTreeSet<RuleId>,
    ) -> Result<Option<BTreeSet<GlobalVertexId>>, Broken<G::Error>> {
        let ways = rules.iter().map(|id| {
            let rule = self.rules.get(*id)?;
            let look = indexes.and_then(|indexes| Look::of(indexes, label, rule.own()));
            look.or_else(|| Look::back(rule.lead()?))
        });
        let Some(ways) = ways.collect::<Option<Vec<_>>>() else {
            return Ok(None);
        };
        let found = ways.into_iter().map(|Look { step, rows }| async move {
            let rows = self.after(&[step], rows).await?;
            Ok::<_, Broken<G::Error>>(vertices(&rows, START))
        });
        let found = try_join_all(found).await?;
        Ok(Some(found.into_iter().flatten().collect()))
    }
}

/// A step that finds vertices without a look at all of them, and the rows it is
/// to take: they are in [`START`] then.
struct Look {
    step: Step,
    rows: Vec<Row>,
}

impl Look {
    /// The one for the vertices with `label` of which `facts` may be so, by the
    /// one of `indexes` that goes by the most of them.
    fn of(indexes: &Indexes, label: NodeLabel, facts: &[Fact]) -> Option<Self> {
        let equal = facts.iter();
        let equal = equal.filter(|fact| fact.comparison() == Comparison::Equal);
        let equal: BTreeMap<PropertyId, &[Kept]> =
            equal.map(|fact| (fact.property(), fact.any())).collect();
        let told = |index: &Readable| -> Vec<_> {
            let by = index.plain().into_iter();
            let by = by.flat_map(|by| by.properties().collect::<Vec<_>>());
            by.map_while(|property| equal.get(&property)).collect()
        };
        let all = indexes.readable(Carriers::Nodes(label));
        let all = all.map(|index| (told(&index), index));
        let (sought, index) = all.max_by_key(|(sought, _)| sought.len())?;
        if sought.is_empty() {
            return None;
        }
        let mut rows = vec![Row::default()];
        let mut alike = Vec::new();
        let mut slot = START;
        for any in sought {
            slot = slot.next();
            alike.push(Alike::This(Expr::Bound(slot)));
            let with = |row: &Row| -> Vec<_> {
                let any = any.iter();
                any.map(|kept| row.with([(slot, kept.value())])).collect()
            };
            rows = rows.iter().flat_map(with).collect();
        }
        let by = Vec::new();
        let step = Step::Lookup(
            START,
            label,
            Lookup {
                index,
                ways: vec![looking::Way {
                    alike,
                    by,
                    holding: Vec::new(),
                }],
            },
            Untold::Everywhere,
        );
        Some(Self { step, rows })
    }

    /// The one for the vertices from which the first edge of `lead` leads where
    /// it may, if all of those are known.
    fn back(lead: &Lead) -> Option<Self> {
        let first = lead.first();
        let near = lead.near()?.iter();
        let near = near.map(|vertex| Row::of([(NEXT, Element::Node(*vertex).into_value())]));
        Some(Self {
            step: hop(first, first.heading.reversed(), (NEXT, START)),
            rows: near.collect(),
        })
    }
}
