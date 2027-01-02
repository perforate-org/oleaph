//! GQL and SQL, as a procedure asks it of the space's graph.
//!
//! The engine is linked into the component that asks, so that every replica
//! runs the same one, and what it does counts against the call's fuel.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::ready;
use std::rc::Rc;
use std::time::Duration;

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_codec::{Order, Reader};
use oleaph_gql::{
    Allowed, Answered, Broken, Catalog, Changes, Counted, Distance, Draft, Edit, Graph, Listing,
    Mark, Named, Outline, Page, Paged, Parsed, RecordOf, Resume, Sequence, Stretch, SubGraph,
    Unnamed, Unplaced, Uuid, Uuids, View, Viewed, Writer,
};
use oleaph_graph::{Ask, Finding, GlobalVertexId, GraphRead, found};

pub use oleaph_gql::{
    Answer, BadName, Cause, Fault, Hop, Missing, Name, Refused, Statement, Text, Unfit, Value, Way,
    Why, numbered,
};

use crate::__bindings::oleaph::db::{engine as host, results};
use crate::error::{Failed, Refusal};

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// It cannot be asked: it does not parse, names what is not there, or
    /// asks for what is not supported.
    #[error(transparent)]
    Unfit(#[from] Unfit),
    /// It writes a name that cannot be given a number.
    #[error(transparent)]
    Unnamed(#[from] Unnamed),
    /// It was to change a node that is not there.
    #[error(transparent)]
    Missing(#[from] Missing),
    /// It would leave something that does not keep to a table.
    #[error("{told}")]
    Breach {
        /// What does not keep to it.
        why: Why,
        /// It in words.
        told: String,
    },
    /// It came to nothing as it ran.
    #[error("{0}")]
    Broken(#[from] Broken<Refusal>),
}

impl Error {
    /// What kind of failure it is.
    #[must_use]
    pub fn why(&self) -> Cause {
        match self {
            Self::Unfit(unfit) => unfit.into(),
            Self::Unnamed(unnamed) => unnamed.into(),
            Self::Missing(missing) => missing.into(),
            Self::Breach { why, .. } => why.into(),
            Self::Broken(broken) => broken.why(|refusal| (*refusal).into()),
        }
    }
}

impl From<Refusal> for Cause {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Missing => Self::Missing,
            Refusal::Full => Self::Full,
            Refusal::Mistyped => Self::Mistyped,
            Refusal::Taken => Self::Taken,
            Refusal::Crowded => Self::Failed,
            Refusal::Unkept | Refusal::Reserved | Refusal::Misnamed | Refusal::TooLarge => {
                Self::Unfit
            }
            Refusal::ReadOnly
            | Refusal::Declined
            | Refusal::Undeclared
            | Refusal::NotAnInteger
            | Refusal::Overflow
            | Refusal::Writing
            | Refusal::Unindexed => Self::Refused,
        }
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Broken::Unread(refusal).into()
    }
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self::with(error.to_string())
    }
}

/// The answer to `statement`, which only reads: what
/// [`Query::ask`](crate::Query::ask) asks, for an engine that has a query and
/// no call.
///
/// # Errors
///
/// As [`Query::ask`](crate::Query::ask).
pub fn read(statement: &Statement) -> Result<Answer, Error> {
    ask(statement, find_out)
}

/// The answer to `statement`, which may change the graph: what
/// [`Update::ask`](crate::Update::ask) asks, as [`read`] is what
/// [`Query::ask`](crate::Query::ask) does.
///
/// # Errors
///
/// As [`Update::ask`](crate::Update::ask).
pub fn write(statement: &Statement) -> Result<Answer, Error> {
    ask(statement, carry_out)
}

/// As [`read`], of what whoever made the call may see: what
/// [`ForCaller::ask`](crate::ForCaller::ask) asks.
///
/// # Errors
///
/// As [`ForCaller::ask`](crate::ForCaller::ask).
pub fn read_for_caller(statement: &Statement) -> Result<Answer, Error> {
    ask(statement, |within, text, parameters| {
        let allowed = seen(within, allowed()?);
        find_out_for(allowed.as_ref(), &Parsed::of(text)?, parameters)
    })
}

/// The name of the results that are answers of queries, which no [`Cache`] of an
/// app has.
///
/// [`Cache`]: crate::Cache
pub(crate) const KEPT: &str = "oleaph:gql";

/// As [`read`], as the node keeps the answer for other calls, if it does: what
/// [`Cached`](crate::Cached) asks.
///
/// # Errors
///
/// As [`read`].
pub(crate) fn read_kept(text: &Text, parameters: Parameters) -> Result<Answer, Error> {
    let recalled = asking(text, &parameters).and_then(|asked| results::get(KEPT, &asked).ok());
    let answer = recalled.and_then(|kept| Answer::decode(&mut Reader::new(&kept)).ok());
    // What has no answer that may be kept, as what asks the time, has one for
    // this call. Any other is told why it has none.
    answer.map_or_else(|| read(&Statement::new(text.clone(), parameters)), Ok)
}

/// The query of `text` and `parameters` as an argument; `None` for one that is
/// too large to be.
fn asking(text: &Text, parameters: &Parameters) -> Option<Vec<u8>> {
    let mut asked = Vec::new();
    text.encode(&mut asked).ok()?;
    let fields = parameters.clone().into_iter().collect();
    asked.extend(Value::Record(fields).to_binary_bytes().ok()?);
    Some(asked)
}

/// The answer to the query that [`read_kept`] `asked`, to be kept.
pub(crate) fn answer_to_keep(asked: &[u8]) -> Result<Vec<u8>, Failed> {
    let misread = |_| Failed::with("it is no query");
    let mut reader = Reader::new(asked);
    let text = Text::decode(&mut reader).map_err(misread)?;
    let Ok(Value::Record(fields)) = Value::from_binary_bytes(reader.rest()) else {
        return Err(Failed::with("its parameters are none"));
    };
    let answer = read(&Statement::new(text, fields.into_iter().collect()))?;
    let mut kept = Vec::new();
    let encoded = answer.encode(&mut kept);
    encoded.map_err(|error| Failed::with(error.to_string()))?;
    Ok(kept)
}

/// As [`write()`], of what whoever made the call may see and change: what
/// [`ForCaller::ask`](crate::ForCaller::ask) asks in an update.
///
/// # Errors
///
/// As [`ForCaller::ask`](crate::ForCaller::ask).
pub fn write_for_caller(statement: &Statement) -> Result<Answer, Error> {
    ask(statement, |within, text, parameters| {
        let (allowed, parsed) = (allowed()?, Parsed::of(text)?);
        if parsed.is_edit() {
            // Where nobody ever granted anything, they see all of it.
            let allowed = allowed.unwrap_or_else(Allowed::to_read);
            let allowed = seen(within, Some(allowed)).unwrap_or_default();
            carry_out_for(&allowed, Writer::new, (&parsed, parameters))
        } else {
            find_out_for(seen(within, allowed).as_ref(), &parsed, parameters)
        }
    })
}

/// What is `allowed` in the part of the graph `within`; `None` for anything.
fn seen(within: Option<&SubGraph>, allowed: Option<Allowed>) -> Option<Allowed> {
    match within {
        None => allowed,
        Some(within) => {
            Some(allowed.map_or_else(|| within.allowed(), |allowed| within.of(&allowed)))
        }
    }
}

/// What whoever made the call was granted: `None` where nobody ever granted
/// anything.
fn allowed() -> Result<Option<Allowed>, Refusal> {
    let Some(held) = host::allowed()? else {
        return Ok(None);
    };
    let allowed = Allowed::decode(&mut Reader::new(&held));
    allowed.map(Some).map_err(|_malformed| Refusal::Declined)
}

/// The answer to the query `parsed`, which only reads, for `parameters`, to one
/// who sees what is `allowed`.
fn find_out_for(
    allowed: Option<&Allowed>,
    parsed: &Parsed,
    parameters: &Parameters,
) -> Result<Answer, Error> {
    let names = names()?;
    let Some(allowed) = allowed else {
        return found(parsed, parameters, &names, &Beside);
    };
    let view = View::new(allowed, &names);
    let beside = Viewed::new(&view, &Beside);
    let answer = found(parsed, parameters, view.catalog(), &beside);
    beside.sure()?;
    answer
}

/// The answer to the query `parsed`, which may change the graph, for
/// `parameters`, to one who sees and changes what is `allowed`, as `opened`
/// has them do that.
fn carry_out_for(
    allowed: &Allowed,
    opened: fn(&Allowed, &Catalog, &[Named]) -> Writer,
    (parsed, parameters): (&Parsed, &Parameters),
) -> Result<Answer, Error> {
    let mut catalog = names()?;
    let mut writer = opened(allowed, &catalog, &[]);
    let parameters = &*parsed.timed(parameters, now);
    let edit = match Edit::new(parsed, writer.catalog(), parameters) {
        // They are told the same of a name that is hidden from them as of one
        // that nothing goes by.
        Err(Unfit::Refused(Refused::Unlearned(unlearned)))
            if unlearned.iter().all(|named| allowed.names(named)) =>
        {
            catalog = learn(&catalog, &unlearned)?;
            writer = opened(allowed, &catalog, &unlearned);
            Edit::new(parsed, writer.catalog(), parameters)
        }
        Err(Unfit::Refused(Refused::Unlearned(_))) if let Some(fault) = writer.unnamed() => {
            return Err(Broken::Fault(fault).into());
        }
        edit => edit,
    }?;
    let edited = async {
        let ran = writer.run((&edit, parameters), Draft::of(&Beside, &catalog));
        let (answered, draft) = ran.await?.into_parts();
        let changes = draft.conclude().await;
        Ok((answered, changes.map_err(|broken| writer.heard(broken))?))
    };
    settle(edited, &catalog)
}

/// The values of a query's parameters, by their names.
type Parameters = BTreeMap<String, Value>;

/// `parameters` by their names.
pub(crate) fn named<K: Into<String>>(
    parameters: impl IntoIterator<Item = (K, Value)>,
) -> Parameters {
    let parameters = parameters.into_iter();
    parameters
        .map(|(name, value)| (name.into(), value))
        .collect()
}

/// What `answer` answers to `statement`.
fn ask(
    statement: &Statement,
    answer: fn(Option<&SubGraph>, &Text, &Parameters) -> Result<Answer, Error>,
) -> Result<Answer, Error> {
    let answered =
        statement.answered(|within, text, parameters| ready(answer(within, &text, parameters)));
    // Nothing here waits: a host call returns with what it found.
    answered.now_or_never().ok_or(Refusal::Declined)?
}

/// The answer to the query `text`, which only reads, for `parameters`,
/// in the part of the graph `within`.
fn find_out(
    within: Option<&SubGraph>,
    text: &Text,
    parameters: &Parameters,
) -> Result<Answer, Error> {
    let allowed = within.map(SubGraph::allowed);
    find_out_for(allowed.as_ref(), &Parsed::of(text)?, parameters)
}

/// What the query `parsed` finds in `graph`, whose names are those in
/// `catalog`, for `parameters`.
fn found<G: Graph<Error = Refusal>>(
    parsed: &Parsed,
    parameters: &Parameters,
    catalog: &Catalog,
    graph: &G,
) -> Result<Answer, Error> {
    let parameters = &*parsed.timed_by(catalog, parameters, now);
    let query = oleaph_gql::Query::new(parsed, catalog, parameters)?;
    let answered = async { query.run(graph).await?.answer(catalog).await };
    let answered = answered.now_or_never().ok_or(Refusal::Declined)??;
    // A label without a name is one that a program numbered.
    let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
    Ok(answer)
}

/// The answer to the query `text`, which may change the graph, for
/// `parameters`, in the part of it `within`.
fn carry_out(
    within: Option<&SubGraph>,
    text: &Text,
    parameters: &Parameters,
) -> Result<Answer, Error> {
    let parsed = Parsed::of(text)?;
    let allowed = within.map(SubGraph::allowed);
    if !parsed.is_edit() {
        // It has better ways to read what none of its parts changes; the host
        // tells of what the call changed before.
        return find_out_for(allowed.as_ref(), &parsed, parameters);
    }
    if let Some(allowed) = &allowed {
        let openly = |may: &Allowed, names: &Catalog, heard: &[Named]| {
            Writer::new(may, names, heard).openly()
        };
        return carry_out_for(allowed, openly, (&parsed, parameters));
    }
    let mut catalog = names()?;
    let parameters = &*parsed.timed(parameters, now);
    let edit = match Edit::new(&parsed, &catalog, parameters) {
        Err(Unfit::Refused(Refused::Unlearned(unlearned))) => {
            catalog = learn(&catalog, &unlearned)?;
            Edit::new(&parsed, &catalog, parameters)
        }
        edit => edit,
    }?;
    let edited = async {
        let mut edited = Draft::of(&Beside, &catalog).run(&edit).await?;
        let answered = edited.answer(&catalog).await?;
        Ok((answered, edited.into_draft().conclude().await?))
    };
    settle(edited, &catalog)
}

/// Makes the changes that an edit has `edited` the graph by, whose names are
/// those in `catalog`: its answer.
fn settle(
    edited: impl Future<Output = Result<(Answered<Unplaced>, Changes), Broken<Refusal>>>,
    catalog: &Catalog,
) -> Result<Answer, Error> {
    let edited = edited.now_or_never().ok_or(Refusal::Declined)?;
    let (answered, changes) = edited.map_err(|broken| told(broken, catalog))?;
    let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
    Ok(answer.placed(&change(&changes)?))
}

/// What time it is, for the whole of the call.
fn now() -> Duration {
    Duration::from_nanos(host::now())
}

/// `broken`, in the names of `catalog` where it knew numbers alone.
fn told(broken: Broken<Refusal>, catalog: &Catalog) -> Error {
    if let Broken::Fault(Fault::Breach(breach)) = broken {
        Error::Breach {
            why: breach.why(),
            told: breach.told(catalog),
        }
    } else {
        broken.into()
    }
}

/// Has the host make `changes`: the number that each vertex they add has got.
fn change(changes: &Changes) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Error> {
    if changes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut outline = Vec::new();
    let encoded = Outline::of(changes).encode(&mut outline);
    encoded.map_err(|_too_many| Refusal::Crowded)?;
    let placed = host::change(&outline).map_err(|refusal| {
        let refusal = Refusal::from(refusal);
        if refusal == Refusal::Taken {
            Broken::from(Fault::Taken(None))
        } else {
            Broken::Unread(refusal)
        }
    })?;
    let placed = placed
        .into_iter()
        .map(vertex)
        .collect::<Result<Vec<_>, _>>()?;
    let added = changes.added.iter().map(|added| added.vertex);
    Ok(added.zip(placed).collect())
}

/// The vertex that the host calls `bits`.
fn vertex(bits: u64) -> Result<GlobalVertexId, Refusal> {
    GlobalVertexId::from_bits(bits).ok_or(Refusal::Declined)
}

thread_local! {
    /// The names of the graph, once the call asked for them: an instance runs
    /// one call, and none but the call changes them as it runs.
    static NAMES: RefCell<Option<Rc<Catalog>>> = const { RefCell::new(None) };
}

/// Gives each of `unlearned` a number, which `catalog` has none for: the names
/// with them.
fn learn(catalog: &Catalog, unlearned: &[Named]) -> Result<Rc<Catalog>, Error> {
    // It says why a name can have none, which the host does not.
    let _next = catalog.learn(unlearned)?;
    let wanted = unlearned.iter().map(|named| match named {
        Named::NodeLabel(name) => Ok(host::Named::NodeLabel(name.to_string())),
        Named::EdgeLabel(name) => Ok(host::Named::EdgeLabel(name.to_string())),
        Named::Property(name) => Ok(host::Named::Property(name.to_string())),
        _ => Err(Refusal::Declined),
    });
    host::learn(&wanted.collect::<Result<Vec<_>, _>>()?).map_err(Refusal::from)?;
    NAMES.with_borrow_mut(|names| *names = None);
    Ok(names()?)
}

/// The names of the graph.
fn names() -> Result<Rc<Catalog>, Refusal> {
    if let Some(names) = NAMES.with_borrow(Option::clone) {
        return Ok(names);
    }
    let held = host::catalog()?;
    let read = held.map(|bytes| Catalog::decode(&bytes)).transpose();
    let read = Rc::new(
        read.map_err(|_malformed| Refusal::Declined)?
            .unwrap_or_default(),
    );
    NAMES.with_borrow_mut(|names| *names = Some(Rc::clone(&read)));
    Ok(read)
}

/// The space's graph, as the host reads it beside the call.
struct Beside;

/// What `ask` finds for each of `items`, in halves of them where the host has
/// too much to tell at once.
fn in_parts<I, T>(
    items: &[I],
    ask: &impl Fn(&[I]) -> Result<Vec<T>, Refusal>,
) -> Result<Vec<T>, Refusal> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    match ask(items) {
        Err(Refusal::Crowded) if items.len() > 1 => {
            let (first, rest) = items.split_at(items.len().div_ceil(2));
            let mut found = in_parts(first, ask)?;
            found.extend(in_parts(rest, ask)?);
            Ok(found)
        }
        found => found,
    }
}

/// What each of `reads` finds.
fn find(reads: &[GraphRead]) -> Result<Vec<Finding>, Refusal> {
    let mut asked = Vec::new();
    for read in reads {
        read.encode(&mut asked);
    }
    let told = host::read(&asked)?;
    let mut told = Reader::new(&told);
    let each = reads.iter().map(|_| found::decode(&mut told));
    each.collect::<Result<_, _>>()
        .map_err(|_malformed| Refusal::Declined)
}

/// `page`, as the host is asked for it.
fn page(page: &Page) -> host::Page {
    host::Page {
        partition: page.partition.get(),
        start: page.stretch.start.clone(),
        end: page.stretch.end.clone(),
        order: match page.order {
            Order::Ascending => host::Order::Ascending,
            Order::Descending => host::Order::Descending,
        },
        most: page.most,
    }
}

/// What each of `records` holds.
fn held(records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
    let of: Vec<_> = records.iter().map(RecordOf::parts).collect();
    Ok(host::records(&of)?)
}

/// What a sequence was asked came to, as the host `told`.
fn counted<T>(told: Result<T, host::Refusal>) -> Result<Counted<T>, Refusal> {
    match told {
        Ok(done) => Ok(Counted::Done(done)),
        Err(host::Refusal::Full) => Ok(Counted::Spent),
        Err(host::Refusal::Missing) => Ok(Counted::Gone),
        Err(other) => Err(other.into()),
    }
}

impl Graph for Beside {
    type Error = Refusal;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, oleaph_graph::Refusal>>, Refusal> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let told = |finding: Finding| {
            finding.map_or_else(
                |refusal| Ok(Err(refusal)),
                |found| A::found(found).map(Ok).ok_or(Refusal::Declined),
            )
        };
        in_parts(&reads, &find)?.into_iter().map(told).collect()
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
        in_parts(records, &held)
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Refusal> {
        let listed = host::nodes(label.map(NodeLabel::id))?;
        listed.into_iter().map(vertex).collect()
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Refusal> {
        let mark = Cell::new(Mark::default());
        let ask = |part: &[Stretch]| {
            let of = part.iter();
            let of: Vec<_> = of.map(|of| (of.start.clone(), of.end.clone())).collect();
            let listing = host::entries(&of)?;
            let read = Mark::decode(listing.mark.as_deref());
            mark.set(read.map_err(|_malformed| Refusal::Declined)?);
            Ok(listing.entries)
        };
        let entries = if stretches.is_empty() {
            ask(stretches)?
        } else {
            in_parts(stretches, &ask)?
        };
        Ok(Listing {
            mark: mark.get(),
            entries,
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Refusal> {
        in_parts(pages, &|part: &[Page]| {
            let asked: Vec<_> = part.iter().map(page).collect();
            let told = host::pages(&asked)?.into_iter();
            let each = told.map(|paged| {
                let mark = Mark::decode(paged.mark.as_deref());
                Ok(Paged {
                    mark: mark.map_err(|_malformed| Refusal::Declined)?,
                    entries: paged.entries,
                })
            });
            each.collect()
        })
    }

    async fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, Refusal> {
        let most = u32::try_from(count).map_err(|_too_many| Refusal::Crowded)?;
        let last = counted(host::numbers(&sequence.name(), most))?;
        Ok(match last {
            Counted::Done(last) => {
                Counted::Done(sequence.given(sequence.kept(last, Resume::After), count))
            }
            Counted::Spent => Counted::Spent,
            Counted::Gone => Counted::Gone,
        })
    }

    /// The host tells none without giving one.
    async fn reached(&self, _sequence: Sequence) -> Result<Option<i64>, Refusal> {
        Err(Refusal::Declined)
    }

    async fn resume(
        &self,
        sequence: Sequence,
        number: i64,
        resume: Resume,
    ) -> Result<Counted<()>, Refusal> {
        let how = match resume {
            Resume::With => host::Resuming::At,
            Resume::After => host::Resuming::After,
        };
        counted(host::resume(&sequence.name(), number, how))
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Refusal> {
        let seed = host::draw()?.try_into();
        let seed = seed.map_err(|_malformed| Refusal::Declined)?;
        Ok(uuids.drawn(&seed, now(), count))
    }
}
