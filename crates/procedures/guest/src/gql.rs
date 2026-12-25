//! GQL, as a procedure asks it of the namespace's graph.
//!
//! The engine is linked into the component that asks, so that every replica
//! runs the same one, and what it does counts against the call's fuel.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_codec::Reader;
use oleaph_gql::{
    Answered, Broken, Catalog, Graph, Listing, Mark, Page, Paged, Parsed, RecordOf, Stretch,
};
use oleaph_graph::{Ask, Finding, GlobalVertexId, GraphRead, found};

pub use oleaph_gql::{Answer, Fault, Refused, Text, Unfit, Value};

use crate::__bindings::oleaph::db::engine as host;
use crate::error::{Failed, Refusal};

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// It cannot be asked: it does not parse, names what is not there, or
    /// asks for what is not supported.
    #[error(transparent)]
    Unfit(#[from] Unfit),
    /// It came to nothing as it ran.
    #[error("{0}")]
    Broken(#[from] Broken<Refusal>),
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

/// The answer to the query `text`, which only reads, for `parameters`: what
/// [`Query::gql`](crate::Query::gql) asks, for an engine that has a query
/// and no call.
///
/// # Errors
///
/// As [`Query::gql`](crate::Query::gql).
pub fn read(text: Text, parameters: &BTreeMap<String, Value>) -> Result<Answer, Error> {
    let parsed = Parsed::of(text)?;
    let catalog = names()?;
    let query = oleaph_gql::Query::new(&parsed, &catalog, parameters)?;
    let answered = async { query.run(&Beside).await?.answer(&catalog).await };
    // Nothing here waits: a host call returns with what it found.
    let answered = answered.now_or_never().ok_or(Refusal::Declined)??;
    // A label without a name is one that a program numbered.
    let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
    Ok(answer)
}

/// The names of the graph. They are as they were before the call, for as long
/// as it runs, and an instance runs one call.
fn names() -> Result<Rc<Catalog>, Refusal> {
    thread_local! {
        static NAMES: OnceCell<Rc<Catalog>> = const { OnceCell::new() };
    }
    if let Some(names) = NAMES.with(|names| names.get().cloned()) {
        return Ok(names);
    }
    let held = host::catalog()?;
    let read = held.map(|bytes| Catalog::decode(&bytes)).transpose();
    let read = Rc::new(
        read.map_err(|_malformed| Refusal::Declined)?
            .unwrap_or_default(),
    );
    Ok(NAMES.with(|names| Rc::clone(names.get_or_init(|| read))))
}

/// The namespace's graph, as the host reads it beside the call.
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

/// What each of `records` holds.
fn held(records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
    let of: Vec<_> = records.iter().map(RecordOf::parts).collect();
    Ok(host::records(&of)?)
}

impl Graph for Beside {
    type Error = Refusal;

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
        let vertex = |bits| GlobalVertexId::from_bits(bits).ok_or(Refusal::Declined);
        listed.into_iter().map(vertex).collect()
    }

    /// Nothing of any index: the host reads no span of keys yet, and a mark
    /// older than every index has a query read the vertices instead.
    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Refusal> {
        Ok(Listing {
            mark: Mark::default(),
            entries: vec![Vec::new(); stretches.len()],
        })
    }

    /// Nothing either: such a mark has a query walk the edges instead.
    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Refusal> {
        let nothing = Paged {
            mark: Mark::default(),
            entries: Vec::new(),
        };
        Ok(vec![nothing; pages.len()])
    }
}
