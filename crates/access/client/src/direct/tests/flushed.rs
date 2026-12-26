//! What a flush does past the last key it copies.

use futures_util::FutureExt as _;
use oleaph_meta::{After, Deletes, Flow, Flushed, Flushing, NamespaceName};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Abort, Outcome, Span, Version};

use super::{Scripted, begun};
use crate::across::flush::{Unflushed, flush};
use crate::remote::{Call, Reply};
use crate::shards::Error;

/// A round that carries deletes from a namespace that holds no key into one
/// that holds `date`, whose delete comes out as `outcome`: how it went, and
/// how many commands it proposed.
fn emptied(outcome: Outcome) -> (Result<(), Unflushed>, usize) {
    let into = NamespaceId::new(5);
    let date = (b"date".to_vec(), b"old".to_vec());
    let shards = Scripted::new([
        begun(),
        Reply::Parcel(None),
        Reply::Begun {
            shard: Shard::whole(into, ShardId::FIRST),
            at: Version::new(4),
        },
        Reply::Entries(vec![date]),
        Reply::Applied(outcome),
    ]);
    let archive = Flow::new("archive".parse().unwrap()).after(After::Keep(Deletes::Carry));
    let source = (NamespaceName::default_name(), Span::FULL);
    let flushing = Flushing::new(0, source, archive, Flushed::default());
    let round = flush(&shards, (NamespaceId::DEFAULT, into), &flushing);
    let went = round.now_or_never().expect("ready").map(drop);
    let calls = shards.calls.into_inner();
    let proposed = calls.iter().filter(|call| matches!(call, Call::Propose(_)));
    (went, proposed.count())
}

#[test]
fn a_key_past_the_last_copied_is_deleted_or_the_flush_says_why_not() {
    let committed = Outcome::Committed(Version::new(5));
    assert_eq!(emptied(committed), (Ok(()), 1), "deleted");
    let unheard = Abort::Unheard(NamespaceId::DEFAULT);
    let refused = Unflushed::Step(Error::Refused(unheard.clone()));
    assert_eq!(emptied(Outcome::Aborted(unheard)), (Err(refused), 1), "why");
}
