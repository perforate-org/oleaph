//! What each host call of an engine of a query language does on the call's
//! session.
//!
//! An engine runs within the call, as `oleaph-gql` does in a guest of
//! `oleaph-procedure`, so that all who run the call again run the same one.
//! It reads through the session, and with no more than the call may.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_codec::{Order, Reader};
use oleaph_gql::{Mark, Outline, RecordOf, Resume, Stretch};
use oleaph_grants::Grants;
use oleaph_graph::{GlobalVertexId, GraphRead, Vgp, found};
use oleaph_storage::{Caller, Calling, End, Limit, Span, Window, group};

use crate::host::Host;
use crate::host::edit;
use crate::host::oleaph::db::engine::{self, Listing, Named, Page, Paged, Resuming};
use crate::host::oleaph::db::graph::Refusal;
use crate::host::reach::{MOST_READ, Served, on, vertex};
use crate::host::standing::Own;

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

/// What `caller` may see of the graph by the grants that it keeps as `held`:
/// `None` when that is all of it.
fn allowed(held: Option<&[u8]>, caller: &Caller) -> Result<Option<Vec<u8>>, Refusal> {
    let grants = Grants::decode(held).map_err(|_malformed| Refusal::Declined)?;
    let principal = match caller {
        Caller::Principal(principal) => Some(principal),
        // No one, a shard, a daemon, or a caller of a kind this host does not
        // know: none is anyone to whom something was granted.
        Caller::Anonymous | Caller::Shard | Caller::Daemon(_) | _ => None,
    };
    let Some(allowed) = grants.of(principal) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let encoded = allowed.encode(&mut out);
    encoded.map_err(|_too_many| Refusal::Crowded)?;
    Ok(Some(out))
}

/// The keys of the records `of` nodes and edges.
fn keys(of: &[(u64, Option<u64>)]) -> Result<Vec<Vec<u8>>, Refusal> {
    if of.len() > MOST_READ {
        return Err(Refusal::Crowded);
    }
    let key = |(node, edge): &(u64, Option<u64>)| Ok(RecordOf::key_beside(vertex(*node)?, *edge));
    of.iter().map(key).collect()
}

/// The span of `stretch`.
fn span(stretch: Stretch) -> Option<Span> {
    Span::new(stretch.start, End::Before(stretch.end))
}

/// Nothing but `key`.
fn alone(key: Vec<u8>) -> Option<Span> {
    let after = [key.as_slice(), &[0]].concat();
    Span::new(key, End::Before(after))
}

/// The one key `key`.
fn only(key: Vec<u8>) -> Option<Window> {
    alone(key).map(Window::from)
}

/// All of `stretches`, after the mark alone.
fn windows(stretches: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Vec<Window>, Refusal> {
    if stretches.len() > MOST_READ {
        return Err(Refusal::Crowded);
    }
    let stretches = stretches.into_iter();
    let stretches =
        stretches.map(|(start, end)| Stretch::new(start, end).and_then(span).map(Window::from));
    let windows = std::iter::once(only(Mark::read_key())).chain(stretches);
    windows.collect::<Option<_>>().ok_or(Refusal::Declined)
}

/// What the keys of `windows` hold: that of the first, a mark, and those of
/// the others, entries of indexes.
fn listed(session: &mut Calling<'_, '_>, windows: &[Window]) -> Served<Listing> {
    let most = MOST_READ.saturating_add(1);
    let Some(held) = session.windows_beside(windows, most)? else {
        return Ok(Err(Refusal::Crowded));
    };
    let mut held = held.into_iter();
    let mark = held.next().into_iter().flatten().next();
    Ok(Ok(Listing {
        mark: mark.map(|(_key, mark)| mark),
        entries: held.collect(),
    }))
}

/// Pages of entries, and the mark beside each.
struct Pages {
    /// The partition of each page.
    partitions: Vec<Vgp>,
    /// Those partitions, each once: the mark of each comes first.
    marked: BTreeSet<Vgp>,
    /// The keys of the marks, and then of the pages.
    windows: Vec<Window>,
}

impl Pages {
    /// Those `asked` for.
    fn of(asked: Vec<Page>) -> Result<Self, Refusal> {
        if asked.len() > MOST_READ {
            return Err(Refusal::Crowded);
        }
        let partitions: Vec<_> = asked.iter().map(|page| Vgp::new(page.partition)).collect();
        let marked: BTreeSet<_> = partitions.iter().copied().collect();
        let marks = marked.iter().map(|partition| only(Mark::key(*partition)));
        let pages = asked.into_iter().map(|page| {
            let partition = Vgp::new(page.partition);
            let limit = Limit::entries(page.most.into());
            if page.most == 0 {
                // Whoever wants the mark alone need not say of which index.
                let mark = alone(Mark::key(partition))?;
                return Some(Window::new(mark, Order::Ascending, limit));
            }
            // Of an index as a whole, any partition's mark will do.
            let whole = Stretch::new(page.start.clone(), page.end.clone());
            let stretch = whole.or_else(|| Stretch::beside(partition, page.start, page.end))?;
            let order = match page.order {
                engine::Order::Ascending => Order::Ascending,
                engine::Order::Descending => Order::Descending,
            };
            Some(Window::new(span(stretch)?, order, limit))
        });
        let windows = marks.chain(pages).collect::<Option<_>>();
        Ok(Self {
            windows: windows.ok_or(Refusal::Declined)?,
            partitions,
            marked,
        })
    }

    /// What there is of each.
    fn told(self, session: &mut Calling<'_, '_>) -> Served<Vec<Paged>> {
        let most = MOST_READ.saturating_add(self.marked.len());
        let Some(held) = session.windows_beside(&self.windows, most)? else {
            return Ok(Err(Refusal::Crowded));
        };
        let mut held = held.into_iter();
        let marks = self.marked.into_iter().zip(held.by_ref());
        let marks: BTreeMap<_, _> = marks
            .filter_map(|(partition, mark)| Some((partition, mark.into_iter().next()?.1)))
            .collect();
        let pages = self.partitions.into_iter().zip(held);
        let told = pages.map(|(partition, entries)| Paged {
            mark: marks.get(&partition).cloned(),
            entries,
        });
        Ok(Ok(told.collect()))
    }
}

impl engine::Host for Host {
    async fn now(&mut self) -> u64 {
        self.standing().asked(Own::Time);
        self.now.nanos()
    }

    async fn catalog(&mut self) -> Result<Option<Vec<u8>>, Refusal> {
        on(self.mailbox(), |session, _| {
            let mut held = session.read_beside(&[group::catalog()])?;
            Ok(Ok(held.pop().flatten()))
        })
        .await
    }

    async fn allowed(&mut self) -> Result<Option<Vec<u8>>, Refusal> {
        on(self.mailbox(), |session, call| {
            let held = session.read_beside(&[group::grants()])?.pop().flatten();
            Ok(allowed(held.as_deref(), &call.caller()))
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
        let windows = windows(stretches)?;
        on(self.mailbox(), move |session, _| listed(session, &windows)).await
    }

    async fn pages(&mut self, pages: Vec<Page>) -> Result<Vec<Paged>, Refusal> {
        let pages = Pages::of(pages)?;
        on(self.mailbox(), move |session, _| pages.told(session)).await
    }

    async fn learn(&mut self, names: Vec<Named>) -> Result<(), Refusal> {
        self.may_change()?;
        on(self.mailbox(), move |session, call| {
            edit::learn(session, call, names)
        })
        .await
    }

    async fn numbers(&mut self, sequence: Vec<u8>, count: u32) -> Result<i64, Refusal> {
        self.may_change()?;
        on(self.mailbox(), move |session, call| {
            edit::numbers(session, call, (&sequence, count))
        })
        .await
    }

    async fn resume(
        &mut self,
        sequence: Vec<u8>,
        number: i64,
        how: Resuming,
    ) -> Result<(), Refusal> {
        self.may_change()?;
        let resume = match how {
            Resuming::At => Resume::With,
            Resuming::After => Resume::After,
        };
        on(self.mailbox(), move |session, call| {
            edit::resume(session, call, (&sequence, number, resume))
        })
        .await
    }

    async fn draw(&mut self) -> Result<Vec<u8>, Refusal> {
        self.standing().asked(Own::Chance);
        let draw = self.drawn();
        on(self.mailbox(), move |session, call| {
            Ok(edit::draw(session, call, draw).map(Vec::from))
        })
        .await
    }

    async fn change(&mut self, outline: Vec<u8>) -> Result<Vec<u64>, Refusal> {
        self.may_change()?;
        let outline = Outline::decode(&outline).map_err(|_no_outline| Refusal::Declined)?;
        if outline.len() > MOST_READ {
            return Err(Refusal::Crowded);
        }
        let draw = self.drawn();
        on(self.mailbox(), move |session, call| {
            edit::change(session, call, (&outline, draw))
        })
        .await
    }
}
