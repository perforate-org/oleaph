//! Lists of the vertices of a graph, for a call that runs ahead on a crash
//! fault tolerant namespace.

use oleaph_graph::{GlobalVertexId, Roster};
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Unsettled};

use super::resolve::clear;
use crate::remote::{AsOf, Call, Look, Reply, Sight};
use crate::shards::pauses::pauses;
use crate::shards::{Error, Shards};

/// The vertices `page` finds on `shard`, which holds its partitions, as of
/// now: once every transaction prepared there by now is decided.
///
/// # Errors
///
/// [`Error::Contended`] when one is not in a long while.
pub(super) async fn listed_at(
    shards: &impl Shards,
    shard: ShardId,
    page: Roster,
) -> Result<(Roster, Vec<GlobalVertexId>), Error> {
    // The same moment each time: what is prepared later is not in the way.
    let moment = shards.now();
    let mut pauses = pauses();
    loop {
        let look = AsOf::new(moment, vec![Look::Vertices(page)]);
        let reply = shards.call(shard, Call::AsOf(look)).await;
        let error = match reply.ok_or(Error::Unanswered)? {
            Reply::AsOf(sights) => return Ok((page, listed(sights)?)),
            other => Error::of(other),
        };
        match &error {
            Error::Refused(abort @ (Abort::Held { .. } | Abort::Locked { .. })) => {
                clear(shards, shard, abort).await;
            }
            Error::Unsettled(Unsettled::Open { .. }) => {}
            _ => return Err(error),
        }
        shards.pause(pauses.next().ok_or(Error::Contended)?).await;
    }
}

/// The vertices of `sights`, which one page saw.
fn listed(mut sights: Vec<Sight>) -> Result<Vec<GlobalVertexId>, Error> {
    if let Some(Sight::Vertices(listed)) = sights.pop() {
        Ok(listed)
    } else {
        Err(Error::Failed("a page of vertices is not one".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_graph::{GlobalVertexId, Roster, Vgp};

    use super::{listed, listed_at};
    use crate::across::telling::tests::{Late, Runs, SECOND, run, write};
    use crate::shards::Error;

    /// What a page of the second shard's vertices finds.
    fn list(late: &Late) -> Result<Vec<GlobalVertexId>, Error> {
        let page = Roster::new(None, Vgp::new(1)..=Vgp::new(1), 9);
        let listed = listed_at(late, SECOND, page);
        listed.now_or_never().unwrap().map(|(_, listed)| listed)
    }

    #[test]
    fn a_list_waits_for_a_transaction_that_was_decided_elsewhere() {
        let late = Late::new(Runs::Later);
        let _committed = write(&late);
        assert!(late.is_locked(), "not told yet");
        late.tick(200);
        assert_eq!(list(&late), Ok(Vec::new()));
        assert_eq!(late.pauses(), 1, "told, and asked again");
        assert_eq!(run(), 1);
    }

    #[test]
    fn a_list_gives_up_on_a_transaction_that_is_never_decided() {
        let late = Late::new(Runs::Nothing);
        late.prepare_only();
        late.tick(200);
        assert_eq!(list(&late), Err(Error::Contended));
    }

    #[test]
    fn an_answer_without_a_page_of_vertices_fails() {
        assert!(matches!(listed(Vec::new()), Err(Error::Failed(_))));
    }
}
