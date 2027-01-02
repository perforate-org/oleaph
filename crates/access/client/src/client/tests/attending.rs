//! Which members of a committee tell a client of changes to what it read.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_storage::{Abort, Barred, Deadline, End, Outcome, Span, Version};
use oleaph_watches::{Heard, Holder, Number, Placed, Reign};

use super::{Node, Nodes, Stopped, committee, ledger, node, ready};
use crate::client::Client;
use crate::remote::{
    Applied, AsOf, Changes, Findings, Heed, Kept, Live, Look, Mind, Read, Reply, Sight, Told, What,
};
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
    let read = Read::app((Deadline::ZERO, oleaph_storage::Chance::Missing), call)?;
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

#[test]
fn a_client_told_that_the_keys_lie_elsewhere_learns_where() {
    let moved = Reply::Misrouted(ledger());
    let client = committee(&[1, 2, 3, 4].map(|id| (id, Node::says(moved.clone()))));
    let learned = client.reach.maps();
    let nobody = BTreeSet::new();
    let unwatched = attended(&client, Trusting::Shard(&nobody));
    assert_eq!(unwatched, Some(Attended::Unwatched(moved)));
    assert!(
        client.reach.maps() > learned,
        "it asks where the shards are"
    );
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

#[test]
fn nothing_older_is_read_than_what_is_minded() {
    let minded = |id: u8| {
        let sights = vec![Sight::Minded(Version::new(7))];
        let kept = Kept::new(Placed::Watching, None, Findings::Sights(sights));
        let told = Told::new(Reign::new(id.into()), What::Kept(kept));
        (id, Node::says(Reply::Told(Box::new(told))))
    };
    let client = committee(&[1, 2, 3, 4].map(minded));
    let span = Span::new("a", End::Before("b".into())).unwrap();
    let looks = vec![Look::Mind(Mind::new(span, Vec::new()))];
    let read = Read::Looks(AsOf::new(Deadline::ZERO, looks));
    let live = Live::read(Holder::new(7), Number::new(1), read);
    let shard = ledger().id();
    assert_eq!(client.provers.lock().floor(shard), Version::new(0));
    let nobody = BTreeSet::new();
    let told = ready(client.attend(shard, live, Trusting::Shard(&nobody))).flatten();
    assert!(matches!(told, Some(Attended::By(_))), "{told:?}");
    assert_eq!(client.provers.lock().floor(shard), Version::new(7));
}

/// What the member 1, which knows the shard as of `version`, is taken to have told
/// of all that applied, by a client that saw the shard as of 6.
fn heeded(version: u64) -> Applied {
    let quiet = Deadline::from_millis(5);
    let through = Applied::Through(Version::new(version));
    let changes = Changes::new(Vec::new(), Heard::new(0), quiet).once(through);
    let told = Told::new(Reign::new(1), What::Changes(changes));
    let client = committee(&[(1, Node::says(Reply::Told(Box::new(told))))]);
    let seen = Reply::Values(Version::new(6), Vec::new());
    client.provers.lock().saw(ledger().id(), &seen);
    let live = Live::heed(
        Holder::new(7),
        Heed::applied((Reign::new(1), Heard::new(0)), None),
    );
    let heard = ready(client.attend(ledger().id(), live, Trusting::Member(node(1))));
    let Some(Some(Attended::By(heard))) = heard else {
        panic!("told");
    };
    let [(Voice::Member(id), heard)] = &heard[..] else {
        panic!("by one member");
    };
    assert_eq!(*id, node(1));
    let What::Changes(taken) = heard.what() else {
        panic!("of changes");
    };
    taken.applied
}

#[test]
fn a_member_that_is_behind_may_lack_some_changes() {
    assert_eq!(heeded(6), Applied::Through(Version::new(6)));
    assert_eq!(heeded(5), Applied::Open(Deadline::from_millis(5)));
}
