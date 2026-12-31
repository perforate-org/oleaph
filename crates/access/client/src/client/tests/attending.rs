//! Which members of a committee tell a client of changes to what it read.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_storage::{Abort, Barred, Deadline, Outcome, Version};
use oleaph_watches::{Holder, Number, Placed, Reign};

use super::{Node, Nodes, Stopped, committee, ledger, node, ready};
use crate::client::Client;
use crate::remote::{Findings, Kept, Live, Read, Reply, Told, What};
use crate::shards::Shards as _;
use crate::shards::voices::{Attended, Trusting, Voice};

const FOUND: Outcome = Outcome::Committed(Version::new(4));

/// What the member `id` tells that watches what it found, `outcome`.
fn told(id: u8, outcome: Outcome) -> Told {
    let kept = Kept::new(Placed::Watching, None, Findings::Outcome(outcome));
    Told::new(Reign::new(id.into()), What::Kept(kept))
}

/// A member that tells so.
fn tells(id: u8, outcome: Outcome) -> (u8, Node) {
    (id, Node::says(Reply::Told(Box::new(told(id, outcome)))))
}

fn attended(client: &Client<Nodes, Stopped>, trusting: Trusting<'_>) -> Option<Attended> {
    let call = crate::fixture::call("get", &["a"]).with_access(oleaph_storage::Access::Read);
    let read = Read::app(Deadline::ZERO, call)?;
    let live = Live::read(Holder::new(7), Number::new(1), read);
    ready(client.attend(ledger().id(), live, trusting)).flatten()
}

/// By the members `ids`, each of which found [`FOUND`].
fn by(ids: &[u8]) -> Attended {
    let told = ids
        .iter()
        .map(|id| (Voice::Member(node(*id)), told(*id, FOUND)));
    Attended::By(told.collect())
}

#[test]
fn as_many_members_watch_what_was_read_as_one_honest_one_takes() {
    let client = committee(&[1, 2, 3, 4].map(|id| tells(id, FOUND)));
    let nobody = BTreeSet::new();
    assert_eq!(
        attended(&client, Trusting::Shard(&nobody)),
        Some(by(&[1, 2]))
    );
    assert_eq!(client.reach.calls(), [1, 2]);
}

#[test]
fn a_member_that_found_something_else_is_not_listened_to() {
    let other = Outcome::Committed(Version::new(9));
    let client = committee(&[
        tells(1, other),
        tells(2, FOUND),
        tells(3, FOUND),
        (4, Node::Down),
    ]);
    let nobody = BTreeSet::new();
    assert_eq!(
        attended(&client, Trusting::Shard(&nobody)),
        Some(by(&[2, 3]))
    );
}

#[test]
fn a_doubted_member_is_asked_last() {
    let doubted = BTreeSet::from([node(1)]);
    let client = committee(&[1, 2, 3, 4].map(|id| tells(id, FOUND)));
    assert_eq!(
        attended(&client, Trusting::Shard(&doubted)),
        Some(by(&[2, 3]))
    );
    assert_eq!(client.reach.calls(), [2, 3]);
    let short = [
        tells(1, FOUND),
        tells(2, FOUND),
        (3, Node::Down),
        tells(4, Outcome::Committed(Version::new(9))),
    ];
    let mut both = attended(&committee(&short), Trusting::Shard(&doubted));
    if let Some(Attended::By(told)) = &mut both {
        told.sort_by_key(|(voice, _)| *voice);
    }
    assert_eq!(both, Some(by(&[1, 2])), "but asked, where it takes it");
}

#[test]
fn what_members_refuse_alike_nobody_watches() {
    let refused = Reply::Refused(Abort::Uninstalled);
    let client = committee(&[1, 2, 3, 4].map(|id| (id, Node::says(refused.clone()))));
    let nobody = BTreeSet::new();
    let unwatched = Some(Attended::Unwatched(refused));
    assert_eq!(attended(&client, Trusting::Shard(&nobody)), unwatched);
}

//= docs/live.md#on-bft-spaces
//# the node that you are connected to tells of the changes alone
#[test]
fn a_node_that_is_believed_alone_tells_of_changes_alone() {
    let all = || committee(&[1, 2, 3, 4].map(|id| tells(id, FOUND)));
    let client = all().beside(NodeId::new(2));
    assert_eq!(attended(&client, Trusting::Beside), Some(by(&[2])));
    assert_eq!(client.reach.calls(), [2]);
    assert_eq!(attended(&all(), Trusting::Beside), None, "in no node");
    let barred = Outcome::Aborted(Abort::Barred(Barred::Unallowed));
    let left = committee(&[tells(1, FOUND), tells(2, barred)]).beside(NodeId::new(2));
    assert_eq!(
        attended(&left, Trusting::Beside),
        None,
        "the space may have moved"
    );
    let unable = committee(&[(2, Node::says(Reply::NoReplica))]).beside(NodeId::new(2));
    assert_eq!(attended(&unable, Trusting::Beside), None);
}
