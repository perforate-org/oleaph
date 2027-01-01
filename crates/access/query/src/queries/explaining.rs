//! What someone sees, and why, for one whom the space is open to.
//!
//! Whether they see something is never worked out here: it is read as they read
//! it, as of the moment that all of the explanation is of. Neither is what a permit
//! asks: that is read as someone does who has that permit alone.

mod element;
mod reason;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::try_join;
use oleaph_client::Error::Contended;
use oleaph_client::{Moment, Shards};
use oleaph_crypto::Principal;
use oleaph_gql::{
    Allowed, Answer, Catalog, Explaining, Extent, Parsed, Permit, Query, ResultColumn, Right,
    Selected, Statement, Tallied, Value,
};
use oleaph_grants::{Grants, principal};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use self::element::{Element, Kind, Placed, Seen, Set, Sought, placed};
use self::reason::{Granted, Of, Verdict, because};
use super::sight::{Sight, Tables, When};
use super::{Access, TRIES, is_unlaid, is_unsettled};
use crate::grants::Ungranted;
use crate::unanswered::{Broken, Unanswered};

/// Why they see all where nobody ever said who sees what.
const OPEN: &str = "nobody granted anything in this space yet, so all of it is seen";

/// The nodes that go by `$given`.
const NODES: &str = "FOR id IN $given MATCH (n) WHERE ELEMENT_ID(n) = id RETURN n";

/// The edges from the first to the second of each of `$given`.
const EDGES: &str = "FOR ends IN $given MATCH (a)-[e]->(b) \
                     WHERE ELEMENT_ID(a) = ends.a AND ELEMENT_ID(b) = ends.b RETURN e";

/// What `explaining` asks of `space`, its query with `parameters`.
///
/// Of a query, that is a row for each node and edge that its answer has, and,
/// where they see that, one for each of its properties. Without one it is a row
/// for all nodes, one for those of each label, and the same of the edges.
pub(super) async fn explain<S: Shards>(
    access: &Access<'_, S>,
    space: SpaceId,
    (explaining, parameters): (&Explaining, &BTreeMap<String, Value>),
) -> Result<Answer, Unanswered> {
    let reader = principal(explaining.of()).map_err(Ungranted::from)?;
    let query = explaining
        .query()
        .map(|text| access.parsed(text))
        .transpose()?;
    for _ in 0..TRIES {
        let told = async {
            // It looks at the graph itself, not at what tables say of it.
            let catalog = Tables::Unheeded.of(&access.catalog(space).await?);
            let moment = access.shards().now();
            let grants = access.granted_when(space, (When::Now, moment)).await?;
            let look = Look {
                access,
                at: (space, moment),
                catalog,
                grants,
                reader,
            };
            match &query {
                Some(query) => look.elements(query, parameters).await,
                None => look.labels().await,
            }
        };
        match told.await {
            Err(error) if is_unsettled(&error) || is_unlaid(&error) => {}
            Err(Unanswered::Ungranted(Ungranted::Client(oleaph_client::Error::Unsettled(_)))) => {}
            told => return told,
        }
    }
    Err(Broken::Unread(Contended).into())
}

/// A look at a space as it was at one moment, by the eyes of whoever it takes.
struct Look<'a, 'shards, S> {
    access: &'a Access<'shards, S>,
    at: (SpaceId, Deadline),
    catalog: Arc<Catalog>,
    grants: Arc<Grants>,
    /// Whose sight is to be explained; whoever does not sign without one.
    reader: Option<Principal>,
}

impl<S: Shards> Look<'_, '_, S> {
    /// The answer to `query` of someone who sees what they are `allowed`, or all.
    async fn ask(
        &self,
        allowed: Option<&Allowed>,
        (query, parameters): (&Parsed, &BTreeMap<String, Value>),
    ) -> Result<Answer, Unanswered> {
        let sight = Sight::new(allowed.map(Cow::Borrowed), Arc::clone(&self.catalog));
        let query = Query::new(query, sight.names(), parameters)?.in_room(self.access.room());
        let (space, moment) = self.at;
        let graph = Moment::at(self.access.shards(), space, moment);
        // Nobody hears the tally. But so it is run by the same code as all queries
        // are, of which there would be another copy for a bare `Moment`.
        let graph = Tallied::new(&graph);
        let answer = Box::pin(self.access.run((space, &graph), &query, &sight)).await?;
        Ok(answer.ok_or(Broken::Unread(Contended))?)
    }

    /// What the reader is allowed; `None` where nobody ever said.
    fn allowed(&self) -> Option<Cow<'_, Allowed>> {
        self.grants.of(self.reader.as_ref())
    }

    /// Those of a `kind` that are `sought` which one sees who is `allowed`.
    async fn those(
        &self,
        allowed: Option<&Allowed>,
        (kind, sought): (Kind, &Sought),
    ) -> Result<Vec<Element>, Unanswered> {
        let Some(given) = sought.given(kind) else {
            return Ok(Vec::new());
        };
        let query = Parsed::gql(match kind {
            Kind::Node => NODES,
            Kind::Edge => EDGES,
        })?;
        let parameters = BTreeMap::from([("given".to_owned(), given)]);
        let answer = self.ask(allowed, (&query, &parameters)).await?;
        let first = answer.rows().iter().filter_map(|row| row.first());
        Ok(first.filter_map(Element::of).collect())
    }

    /// What the reader sees of what is `sought`.
    async fn seen(&self, sought: &Sought) -> Result<Seen, Unanswered> {
        let allowed = self.allowed();
        let own = allowed.as_deref();
        let whole = own.map(telling);
        let nodes = self.those(own, (Kind::Node, sought)).await?;
        let edges = self.those(whole.as_ref(), (Kind::Edge, sought)).await?;
        let shown = self.those(own, (Kind::Edge, sought)).await?;
        Ok(Seen::new(nodes, &edges, shown))
    }

    /// Which of what is `sought` of a `kind` one sees who is `allowed`, whichever
    /// nodes they see.
    async fn met(
        &self,
        allowed: &Allowed,
        (kind, sought): (Kind, &Sought),
    ) -> Result<Set, Unanswered> {
        let mut allowed = telling(allowed);
        if kind == Kind::Edge {
            let _new = allowed.allow(Permit::new(Selected::AllNodes, Right::See));
        }
        let met = self.those(Some(&allowed), (kind, sought)).await?;
        Ok(Set::of(&met))
    }

    /// What was granted to the reader that may be about one of `all`, of which those
    /// are `sought`, and of which of these it holds.
    async fn granted(&self, all: &[Placed], sought: &Sought) -> Result<Vec<Granted>, Unanswered> {
        let mut granted = self.grants();
        granted.retain(|one| all.iter().any(|placed| one.is_of(placed.element())));
        // One condition goes with many columns.
        let mut known: BTreeMap<Permit, Set> = BTreeMap::new();
        for one in &mut granted {
            let of = one.of();
            for need in one.needs() {
                let met = match known.get(need.permit()) {
                    Some(met) => met.clone(),
                    None => self.met(need.allowed(), (of, sought)).await?,
                };
                let _same = known.insert(need.permit().clone(), met.clone());
                need.meet(met);
            }
        }
        Ok(granted)
    }

    /// What was granted to the reader.
    fn grants(&self) -> Vec<Granted> {
        reason::each(&self.grants, self.reader.as_ref())
    }

    /// `why`, or that nobody ever said who sees what.
    fn unless_open(&self, why: impl FnOnce() -> Vec<String>) -> Vec<String> {
        if self.grants.each().is_none() {
            vec![OPEN.to_owned()]
        } else {
            why()
        }
    }

    /// Why the reader sees each node and edge that `query` finds, or does not.
    async fn elements(
        &self,
        query: &Parsed,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let now = || Duration::from_nanos(self.at.1.nanos());
        let parameters = &*query.timed(parameters, now);
        let all = placed(&self.ask(None, (query, parameters)).await?);
        let sought = Sought::of(&all);
        let (seen, granted) = try_join(self.seen(&sought), self.granted(&all, &sought)).await?;
        let rows = all.iter().flat_map(|placed| {
            let element = placed.element();
            let there = Verdict::from(seen.has(element));
            let read = element.properties().map(|property| {
                let verdict = Verdict::from(seen.reads(element, property));
                (Of::Property(property), verdict)
            });
            let read: Vec<_> = read.filter(|_| there == Verdict::Seen).collect();
            let told = std::iter::once((Of::There, there)).chain(read);
            let told = told.map(|asked| self.row(placed, asked, (&seen, &granted)));
            told.collect::<Vec<_>>()
        });
        let columns = [
            "row",
            "element",
            "permission",
            "property",
            "allowed",
            "because",
        ];
        Ok(answer(columns, rows.collect()))
    }

    /// Why what is `asked` of an element is as it says, by what is `seen` and was
    /// `granted`.
    fn row(
        &self,
        placed: &Placed,
        asked: (Of<'_>, Verdict),
        (seen, granted): (&Seen, &[Granted]),
    ) -> Vec<Value> {
        let element = placed.element();
        let mut why = self.unless_open(|| {
            let labels = seen.labels(element);
            because(granted, (element, labels), asked)
        });
        if matches!(asked, (Of::There, Verdict::Hidden)) {
            let missing = seen.missing(element).into_iter();
            why.extend(
                missing.map(|(way, node)| {
                    format!("they do not see the node {node} that it leads {way}")
                }),
            );
        }
        let (permission, property) = match (asked.0, element.kind()) {
            (Of::There, Kind::Node) => ("MATCH", Value::Null),
            (Of::There, Kind::Edge) => ("TRAVERSE", Value::Null),
            (Of::Property(name), _) => ("READ", Value::Text(name.to_owned())),
        };
        vec![
            Value::Uint64(placed.row()),
            Value::Text(placed.place().to_owned()),
            Value::Text(permission.to_owned()),
            property,
            Value::Bool(asked.1 == Verdict::Seen),
            texts(why),
        ]
    }

    /// How much of what there is the reader sees, and what lets them.
    async fn labels(&self) -> Result<Answer, Unanswered> {
        let granted = self.grants();
        let allowed = self.allowed();
        let nodes = self.catalog.node_labels().map(|(_, label)| Some(label));
        let edges = self.catalog.edge_labels().map(|(_, label)| Some(label));
        let nodes = std::iter::once(None).chain(nodes);
        let edges = std::iter::once(None).chain(edges);
        let nodes = nodes.map(|label| (Kind::Node, label));
        let mut rows = Vec::new();
        for (kind, label) in nodes.chain(edges.map(|label| (Kind::Edge, label))) {
            let (name, count) = match kind {
                Kind::Node => ("NODES", Statement::count_nodes(label)),
                Kind::Edge => ("EDGES", Statement::count_edges(label)),
            };
            let (text, parameters) = count.query();
            let query = Parsed::of(&text)?;
            let query = (&query, parameters);
            let whole = self.ask(None, query);
            let part = self.ask(allowed.as_deref(), query);
            let (whole, part) = try_join(whole, part).await?;
            let label = label.map(ToString::to_string);
            let is_about = |one: &&Granted| {
                let own = one.label();
                one.of() == kind && (own.is_none() || own == label.as_deref())
            };
            let why = self.unless_open(|| {
                let about = granted.iter().filter(is_about);
                about.map(|one| one.says().to_owned()).collect()
            });
            rows.push(vec![
                Value::Text(name.to_owned()),
                label.map_or(Value::Null, Value::Text),
                first(&whole),
                first(&part),
                texts(why),
            ]);
        }
        let columns = ["elements", "label", "total", "seen", "because"];
        Ok(answer(columns, rows))
    }
}

/// `allowed`, and to read all that the edges have that they let see: to read is not
/// to see.
fn telling(allowed: &Allowed) -> Allowed {
    let read = Permit::new(Selected::AllEdges, Right::Read(Extent::All));
    allowed.iter().cloned().chain([read]).collect()
}

fn texts(all: Vec<String>) -> Value {
    Value::List(all.into_iter().map(Value::Text).collect())
}

/// The one value of `answer`.
fn first(answer: &Answer) -> Value {
    let row = answer.rows().first();
    let value = row.and_then(|row| row.first());
    value.cloned().unwrap_or(Value::Null)
}

fn answer<const N: usize>(columns: [&str; N], rows: Vec<Vec<Value>>) -> Answer {
    let columns = columns.map(|name| ResultColumn::new(name.to_owned()));
    Answer::new(columns.to_vec(), rows)
}
