//! What each host call of an engine of a query language does on the call's
//! session.
//!
//! An engine runs within the call, as `oleaph-gql` does in a guest of
//! `oleaph-procedure`, so that all who run the call again run the same one.
//! It reads through the session, and with no more than the call may.

mod edit;

use lara_graph::NodeLabel;
use oleaph_codec::Reader;
use oleaph_gql::{Mark, Outline, RecordOf, Stretch};
use oleaph_graph::{GlobalVertexId, GraphRead, found};
use oleaph_storage::{Calling, End, Span, Unread, group};

use super::graph::{MOST_READ, on, vertex};
use crate::host::Host;
use crate::host::oleaph::db::engine::{self, Listing, Named};
use crate::host::oleaph::db::graph::Refusal;

/// What a host call answers, once the session could reach the graph.
type Served<T> = Result<Result<T, Refusal>, Unread>;

/// The reads that lie one after another in `bytes`, unless they are more than
/// one call makes.
fn decoded(bytes: &[u8]) -> Result<Vec<GraphRead>, Refusal> {
    let mut reader = Reader::new(bytes);
    let mut reads = Vec::new();
    while reader.remaining() > 0 {
        if reads.len() == MOST_READ {
            return Err(Refusal::Crowded);
        }
        let read = GraphRead::decode(&mut reader).map_err(|_no_read| Refusal::Declined)?;
        reads.push(read);
    }
    Ok(reads)
}

/// What each of `reads` finds, one after another.
fn find(session: &mut Calling<'_, '_>, reads: &[GraphRead]) -> Served<Vec<u8>> {
    let Some(findings) = session.read_graph_within(reads, MOST_READ)? else {
        return Ok(Err(Refusal::Crowded));
    };
    let mut out = Vec::new();
    let told = findings
        .iter()
        .try_for_each(|finding| found::encode(finding, &mut out));
    Ok(told.map(|()| out).map_err(|_too_many| Refusal::Crowded))
}

/// The keys of the records `of` nodes and edges.
fn keys(of: &[(u64, Option<u64>)]) -> Result<Vec<Vec<u8>>, Refusal> {
    if of.len() > MOST_READ {
        return Err(Refusal::Crowded);
    }
    let key = |(node, edge): &(u64, Option<u64>)| {
        let vertex = vertex(*node)?;
        let record = edge.map_or_else(
            || RecordOf::vertex(vertex),
            |number| RecordOf::edge(vertex, number),
        );
        Ok(record.key())
    };
    of.iter().map(key).collect()
}

/// The spans of `stretches`, after that of the mark alone.
fn spans(stretches: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Vec<Span>, Refusal> {
    if stretches.len() > MOST_READ {
        return Err(Refusal::Crowded);
    }
    let mark = Mark::read_key();
    let after = [mark.as_slice(), &[0]].concat();
    let stretches = stretches.into_iter().map(|(start, end)| {
        let Stretch { start, end, .. } = Stretch::new(start, end)?;
        Span::new(start, End::Before(end))
    });
    let mark = Span::new(mark, End::Before(after));
    let spans = std::iter::once(mark).chain(stretches);
    spans.collect::<Option<_>>().ok_or(Refusal::Declined)
}

/// What the keys of `spans` hold: those of the first, a mark, and those of the
/// others, entries of indexes.
fn listed(session: &mut Calling<'_, '_>, spans: &[Span]) -> Served<Listing> {
    let most = MOST_READ.saturating_add(1);
    let Some(held) = session.stretches_beside(spans, most)? else {
        return Ok(Err(Refusal::Crowded));
    };
    let mut held = held.into_iter();
    let mark = held.next().into_iter().flatten().next();
    Ok(Ok(Listing {
        mark: mark.map(|(_key, mark)| mark),
        entries: held.collect(),
    }))
}

impl engine::Host for Host {
    async fn catalog(&mut self) -> Result<Option<Vec<u8>>, Refusal> {
        on(self.mailbox(), |session, _| {
            let mut held = session.read_beside(&[group::catalog()])?;
            Ok(Ok(held.pop().flatten()))
        })
        .await
    }

    async fn read(&mut self, reads: Vec<u8>) -> Result<Vec<u8>, Refusal> {
        let reads = decoded(&reads)?;
        on(self.mailbox(), move |session, _| find(session, &reads)).await
    }

    async fn records(
        &mut self,
        of: Vec<(u64, Option<u64>)>,
    ) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
        let keys = keys(&of)?;
        on(self.mailbox(), move |session, _| {
            session.read_beside(&keys).map(Ok)
        })
        .await
    }

    async fn nodes(&mut self, label: Option<u16>) -> Result<Vec<u64>, Refusal> {
        let label = label.map(NodeLabel::new);
        let listed = on(self.mailbox(), move |session, _| {
            let listed = session.list_graph(label)?;
            Ok(listed.ok_or(Refusal::Crowded))
        })
        .await?;
        Ok(listed.into_iter().map(GlobalVertexId::to_bits).collect())
    }

    async fn entries(&mut self, stretches: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Listing, Refusal> {
        let spans = spans(stretches)?;
        on(self.mailbox(), move |session, _| listed(session, &spans)).await
    }

    async fn learn(&mut self, names: Vec<Named>) -> Result<(), Refusal> {
        on(self.mailbox(), move |session, call| {
            edit::learn(session, call, names)
        })
        .await
    }

    async fn change(&mut self, outline: Vec<u8>) -> Result<Vec<u64>, Refusal> {
        let outline = Outline::decode(&outline).map_err(|_no_outline| Refusal::Declined)?;
        if outline.len() > MOST_READ {
            return Err(Refusal::Crowded);
        }
        let edits = self.edited();
        on(self.mailbox(), move |session, call| {
            edit::change(session, call, (&outline, edits))
        })
        .await
    }
}
