//! Of members that keep a client waiting.

use std::time::Duration;

use oleaph_consensus::NodeId;

use super::super::Time as _;
use super::{Node, agreed, committee, read, unproved, value};

#[test]
fn a_member_that_keeps_its_proof_waiting_holds_nobody_up() {
    let mut nodes = vec![(1, Node::Hangs)];
    nodes.extend((2..=4).map(|id| (id, Node::says(value(1)))));
    let client = committee(&nodes);
    assert_eq!(agreed(&client, read()), Some(value(1)));
    let asked = client.reach.calls();
    assert_eq!(asked.first(), Some(&1), "for a proof");
    client.reach.asked.lock().clear();
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.calls().first(), Some(&2), "for the next one");
}

#[test]
fn a_member_that_does_not_answer_soon_has_another_asked_beside_it() {
    let client = committee(&[
        (1, Node::Hangs),
        (2, Node::says(value(1))),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    let asked = || {
        let before = client.reach.calls().len();
        assert_eq!(agreed(&client, read()), Some(value(1)));
        client.reach.calls().split_off(before)
    };
    assert_eq!(asked(), unproved(1, &[1, 2, 3]), "one more");
    client.time.move_on(Duration::from_secs(3));
    assert_eq!(asked(), unproved(2, &[1, 2, 3]), "is it back?");
    assert_eq!(asked(), unproved(3, &[2, 3]), "it went away");
}

#[test]
fn a_client_that_asks_a_quorum_whether_it_sits_waits_for_no_member_that_went_away() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::Hangs),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.checked(), [1, 2, 3, 4], "the last beside it");
}

#[test]
fn a_member_the_others_did_not_wait_for_is_missed_all_the_same() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::Hangs),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    *client.time.longest.lock() = Some(crate::signed::STATUS_PAUSE);
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.calls(), unproved(1, &[1, 2, 3]), "one more");
    client.time.move_on(Duration::from_secs(3));
    let is_away = |id| client.absent.away(NodeId::new(id), client.time.now());
    assert_eq!([1, 2, 3].map(is_away), [false, true, false]);
}
