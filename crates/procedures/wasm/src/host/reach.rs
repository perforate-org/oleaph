//! How a host call that reaches for the graph, or for what lies beside it, is
//! served by the call's session.

use oleaph_graph::GlobalVertexId;
use oleaph_storage::{Call, Calling, Unread};

use crate::host::oleaph::db::graph::Refusal;
use crate::mailbox::Mailbox;

/// What a host call answers, once the session could reach the graph.
pub(crate) type Served<T> = Result<Result<T, Refusal>, Unread>;

/// The most edges of a node one host call reads: as many as fit a small
/// guest's memory, and a shard reads in well under a millisecond. Fewer in
/// tests, which add them one by one.
pub(crate) const MOST_READ: usize = if cfg!(test) { 16 } else { 65_536 };

/// The vertex a procedure names `node`.
pub(crate) fn vertex(node: u64) -> Result<GlobalVertexId, Refusal> {
    GlobalVertexId::from_bits(node).ok_or(Refusal::Missing)
}

/// Asks the session that serves `mailbox` for what `serve` makes of a change
/// or a read; one a procedure misnames asks nothing.
pub(crate) async fn on<T, F>(mailbox: &Mailbox, serve: F) -> Result<T, Refusal>
where
    T: Send + 'static,
    F: FnOnce(&mut Calling<'_, '_>, &Call) -> Served<T> + Send + 'static,
{
    mailbox.ask(serve).await
}
