mod mails;
mod older;

use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_codec::{Order, Reader};
use oleaph_shard::{Epoch, Shard, ShardId, ShardState, Split};
use oleaph_storage::{
    Collect, Command, Deadline, Decide, Decided, Decision, Draft, End, KvState, Lifetime, Limit,
    Moments, Prepare, Primary, Retention, SpaceId, Span, Stage, Stamp, Standing, TxnId, Unreadable,
    Version, Window, WriteBatch,
};

use super::known::Known;
use super::tree::RECENT;
use super::{Claim, Keys, Proof, StateTree, Unproved, Vouched, moment_label};
use crate::checkpoint::Height;
use crate::fixture::Tick;
use crate::fixture::{ingress, order, shard, vouchers};
use crate::order::IngressId;
use crate::replica::imports::Imports;
use crate::replica::{Ledger, Lookup, Receipt, Receipts};
use crate::view::Time;

/// `batch` as a block's command, from the tests' client, with nonce
/// `nonce`.
fn command(batch: WriteBatch, nonce: u8) -> Vec<u8> {
    let encoded = Command::Kv(batch).encode().unwrap();
    order(&ingress(100, nonce, encoded.payload().to_vec()))
}

fn block(view: u64, commands: Vec<Vec<u8>>) -> Tick {
    Tick::at(Time::new(view), commands)
}

/// The key `key` alone.
fn one(key: &[u8]) -> Span {
    Span::new(key, End::Before([key, &[0]].concat())).unwrap()
}

/// Every entry.
fn every() -> Window {
    Window::from(Span::FULL)
}

/// The entry of `key` alone.
fn only(key: &[u8]) -> Window {
    Window::from(one(key))
}

fn round_trip(proof: &Proof) -> Proof {
    let mut out = Vec::new();
    proof.encode(&mut out).unwrap();
    let mut reader = Reader::new(&out);
    let read = Proof::decode(&mut reader).unwrap();
    reader.finish().unwrap();
    read
}

/// A ledger that applied puts of `a`, `b`, `c` at versions 1 to 3,
/// then removed `b` at version 4.
fn ledger() -> Ledger {
    let mut ledger = Ledger::new(ShardState::default());
    let puts = ["a", "b", "c"]
        .into_iter()
        .zip(1..)
        .map(|(key, nonce)| command(WriteBatch::new().put(key, key), nonce))
        .collect();
    let _put = ledger.apply(&block(1, puts), &vouchers());
    let _removed = ledger.apply(
        &block(2, vec![command(WriteBatch::new().delete("b"), 9)]),
        &vouchers(),
    );
    ledger
}

fn entries(pairs: &[&str]) -> Keys {
    Keys::Read(
        pairs
            .iter()
            .map(|key| (key.as_bytes().to_vec(), key.as_bytes().to_vec()))
            .collect(),
    )
}

#[test]
fn a_leaf_is_hashed_as_it_changes_while_its_key_holds_few_versions() {
    let mut state = KvState::default();
    for version in 1..=5 {
        let batch = Command::Kv(WriteBatch::new().put("a", "1"));
        let _applied = state.apply(Version::new(version), batch).unwrap();
        let versions = state.versions(b"a").unwrap().unwrap();
        let known = if version < 5 {
            Known::Digest(versions.digest())
        } else {
            Known::Unread
        };
        assert_eq!(
            Known::of(Some(&versions.clone().into_versions())),
            known,
            "{version} versions"
        );
    }
    assert_eq!(Known::of(None), Known::Gone);
}

#[test]
fn trees_of_other_states_differ() {
    let ledger = ledger();
    let receipts = Receipts::new();
    let tree = StateTree::of(ledger.state(), (&receipts, &Imports::default()), []).unwrap();
    assert_eq!(
        tree,
        StateTree::of(ledger.state(), (&receipts, &Imports::default()), []).unwrap(),
        "the same state"
    );
    assert_ne!(
        tree,
        StateTree::of(&ShardState::default(), (&receipts, &Imports::default()), []).unwrap(),
        "an empty state"
    );
}

/// `names`, as the keys a proof is asked of.
fn named(names: &[&str]) -> BTreeSet<Vec<u8>> {
    names.iter().map(|name| name.as_bytes().to_vec()).collect()
}

/// A proof by `ledger` of the newest values of `names`.
fn newest(ledger: &Ledger, names: &[&str]) -> Proof {
    ledger.prove(&Claim::Newest(named(names))).unwrap()
}

#[test]
fn a_proof_shows_the_newest_value_of_each_key_asked_for() {
    let ledger = ledger();
    let root = ledger.attested();
    let shown = round_trip(&newest(&ledger, &["c", "a", "b"]));
    assert_eq!(
        shown.newest(root, &named(&["a", "b", "c"])),
        Ok(entries(&["a", "c"])),
        "b was removed"
    );
    assert_eq!(
        shown.newest(root, &named(&["c"])),
        Ok(entries(&["c"])),
        "fewer than it shows"
    );
    assert_eq!(
        shown.newest(root, &named(&["a", "d"])),
        Err(Unproved::Content),
        "it tells nothing of d"
    );
    let other = Ledger::new(ShardState::default()).attested();
    assert_eq!(
        shown.newest(other, &named(&["a"])),
        Err(Unproved::Witness(oleaph_crypto::merkle::Invalid::Root)),
        "another root"
    );
    let span = ledger.prove_keys(&Span::FULL).unwrap();
    assert_eq!(
        span.newest(root, &named(&["a"])),
        Err(Unproved::Content),
        "a proof of a span"
    );
    assert_eq!(
        shown.keys(root, Version::new(4), &only(b"a")),
        Err(Unproved::Content),
        "nor does it show a span"
    );
}

#[test]
fn a_newest_value_is_gone_once_its_time_is_over() {
    let mut ledger = Ledger::new(ShardState::default());
    let lifetime = Lifetime::Until(Deadline::from_millis(2_500));
    let batch = WriteBatch::new().put("a", "a").put_for("e", "e", lifetime);
    let _put = ledger.apply(&at_second(1, 1, vec![batch]), &vouchers());
    let read = |held: &Ledger| {
        let proof = newest(held, &["a", "e"]);
        proof.newest(held.attested(), &named(&["a", "e"]))
    };
    assert_eq!(read(&ledger), Ok(entries(&["a", "e"])));
    let _empty = ledger.apply(&at_second(2, 3, Vec::new()), &vouchers());
    assert_eq!(read(&ledger), Ok(entries(&["a"])), "by the clock");
}

#[test]
fn the_newest_values_of_an_earlier_height_are_those_it_held() {
    let mut ledger = ledger();
    let (height, root) = (ledger.height(), ledger.attested());
    let batch = WriteBatch::new().put("a", "z").put("b", "b");
    let _later = ledger.apply(&block(3, vec![command(batch, 10)]), &vouchers());
    let asked = named(&["a", "b", "c"]);
    let claim = Claim::Newest(asked.clone());
    let back = ledger.prove_back(height, &claim).unwrap().unwrap();
    assert_eq!(back.newest(root, &asked), Ok(entries(&["a", "c"])));
    let before = Height::new(height.get() + 9);
    assert_eq!(ledger.prove_back(before, &claim).unwrap(), None);
}

/// A block at `seconds` seconds after the epoch, of `batches`, each
/// a command that expires a second later.
fn at_second(view: u64, seconds: u64, batches: Vec<WriteBatch>) -> Tick {
    let nanos = |whole: u64| whole.saturating_mul(1_000_000_000);
    let commands = batches
        .into_iter()
        .zip(0_u8..)
        .map(|(batch, nonce)| {
            let encoded = Command::Kv(batch).encode().unwrap();
            let nonce = nonce.saturating_add(u8::try_from(view).unwrap().saturating_mul(16));
            let expiry = nanos(seconds.saturating_add(1));
            order(&ingress(expiry, nonce, encoded.payload().to_vec()))
        })
        .collect();
    Tick::at(Time::new(nanos(seconds)), commands)
}

#[test]
fn a_proof_shows_the_moment_its_version_reads_at() {
    let mut ledger = Ledger::new(ShardState::default());
    let lifetime = Lifetime::Until(Deadline::from_millis(2_500));
    let expiring = WriteBatch::new().put("a", "a").put_for("e", "e", lifetime);
    // Versions 1 and 2 at one second, so the state keeps the moment
    // of 1 alone; version 3 at two seconds; and a block at three that
    // makes no version.
    let first = vec![expiring, WriteBatch::new().put("c", "c")];
    let _first = ledger.apply(&at_second(1, 1, first), &vouchers());
    let later = vec![WriteBatch::new().put("b", "b")];
    let _later = ledger.apply(&at_second(2, 2, later), &vouchers());
    let _empty = ledger.apply(&at_second(3, 3, Vec::new()), &vouchers());
    let root = ledger.attested();
    let (second, newest) = (Version::new(2), Version::new(3));
    assert_eq!(
        ledger
            .prove_keys(&Span::FULL)
            .unwrap()
            .keys(root, newest, &every()),
        Ok(entries(&["a", "b", "c"])),
        "the newest version reads at the clock, past the deadline"
    );
    let older = ledger.prove_keys_at(&every(), second).unwrap();
    assert_eq!(
        older.keys(root, second, &every()),
        Ok(entries(&["a", "c", "e"])),
        "an older one at the moment of the version before it"
    );
    assert_eq!(
        round_trip(&older).keys(root, second, &every()),
        Ok(entries(&["a", "c", "e"])),
        "the moment travels with the proof"
    );
    // A proof whose range starts at version 2, which has no moment of
    // its own, shows none, as if no version before it had one.
    let kv = ledger.kv();
    let tree = StateTree::of(ledger.state(), (&Receipts::new(), &Imports::default()), []).unwrap();
    let mut forged = tree
        .prove_keys(older.summary().clone(), kv, &every(), second)
        .unwrap();
    let label = moment_label(second);
    let range = (
        Bound::Included(label.as_slice()),
        Bound::Included(label.as_slice()),
    );
    let shown = tree.show(kv, range, |_| Ok(None));
    forged.leaves_mut().1.as_mut().unwrap().clock = (second, shown.unwrap());
    let rebuilt = tree.attested(older.summary());
    assert_eq!(
        forged.keys(rebuilt, second, &every()),
        Err(Unproved::Content),
        "a range that skips the version's moment"
    );
}

#[test]
fn a_tree_keeps_the_last_heights_it_sealed() {
    let ledger = ledger();
    let summary = ledger.prove_keys(&Span::FULL).unwrap().summary().clone();
    let kv = ledger.kv();
    let mut tree =
        StateTree::of(ledger.state(), (&Receipts::new(), &Imports::default()), []).unwrap();
    let newest = u64::try_from(RECENT).unwrap() + 1;
    for height in 1..=newest {
        tree.seal(Height::new(height), summary.clone(), kv);
    }
    let proved = |height| {
        tree.prove_keys_back(Height::new(height), kv, &every(), None)
            .unwrap()
    };
    assert!(proved(newest).is_some(), "the newest height");
    assert!(proved(2).is_some(), "the oldest of the last {RECENT}");
    assert!(proved(1).is_none(), "one older than those");
    let then = summary.version();
    let at = |version| {
        tree.prove_keys_back(Height::new(newest), kv, &every(), Some(version))
            .unwrap()
    };
    assert!(
        at(Version::new(1)).is_some(),
        "a version before the height's"
    );
    assert!(at(then).is_some(), "the height's own version");
    assert!(
        at(Version::new(then.get() + 1)).is_none(),
        "a version past the height's"
    );
}

#[test]
fn a_proof_shows_what_the_ledger_holds_at_each_version() {
    let ledger = ledger();
    let root = ledger.attested();
    let all = ledger.prove_keys(&Span::FULL).unwrap();
    let all = round_trip(&all);
    assert_eq!(
        all.summary().version(),
        Version::new(4),
        "the newest version"
    );
    assert_eq!(all.summary().shard(), &shard(), "the shard");
    assert_eq!(
        all.keys(root, Version::new(4), &every()),
        Ok(entries(&["a", "c"])),
        "now"
    );
    let earlier = ledger.prove_keys_at(&every(), Version::new(2)).unwrap();
    assert_eq!(
        round_trip(&earlier).keys(root, Version::new(2), &every()),
        Ok(entries(&["a", "b"])),
        "before c"
    );
    assert!(
        all.keys(root, Version::new(2), &every()).is_err(),
        "the moment of another version is not shown"
    );
    let b = ledger.prove_keys(&one(b"b")).unwrap();
    let b_then = ledger.prove_keys_at(&only(b"b"), Version::new(3)).unwrap();
    assert_eq!(
        b_then.keys(root, Version::new(3), &only(b"b")),
        Ok(entries(&["b"])),
        "b then"
    );
    assert_eq!(
        b.keys(root, Version::new(4), &only(b"b")),
        Ok(entries(&[])),
        "b gone"
    );
    assert_eq!(
        b.keys(root, Version::new(5), &only(b"b")),
        Ok(Keys::Unreadable(Unreadable::Ahead {
            at: Version::new(5),
            newest: Version::new(4)
        })),
        "not yet"
    );
    let none = ledger.prove_keys(&one(b"bb")).unwrap();
    assert_eq!(
        none.keys(root, Version::new(4), &only(b"bb")),
        Ok(entries(&[])),
        "never held"
    );
    assert!(
        b.keys(root, Version::new(4), &only(b"a")).is_err(),
        "a proof of b, which shows a only as its neighbour, proves nothing of a"
    );
    assert!(
        b.keys(root, Version::new(4), &only(b"x")).is_err(),
        "nor of x"
    );
}

#[test]
fn a_proof_of_a_window_shows_no_more_than_it_asks_for() {
    let ledger = ledger();
    let (root, at) = (ledger.attested(), Version::new(3));
    let window = |order, most| Window::new(Span::FULL, order, Limit::entries(most));
    let proved = |asked: &Window| round_trip(&ledger.prove_keys_at(asked, at).unwrap());
    for (order, most, expected) in [
        (Order::Ascending, 0, &[][..]),
        (Order::Ascending, 2, &["a", "b"]),
        (Order::Ascending, 4, &["a", "b", "c"]),
        (Order::Descending, 1, &["c"]),
        (Order::Descending, 2, &["c", "b"]),
        (Order::Descending, 9, &["c", "b", "a"]),
    ] {
        let asked = window(order, most);
        assert_eq!(proved(&asked).keys(root, at, &asked), Ok(entries(expected)));
    }
    let few = proved(&window(Order::Descending, 1));
    assert!(
        few.keys(root, at, &window(Order::Descending, 2)).is_err(),
        "one that shows fewer than asked"
    );
    assert!(few.keys(root, at, &every()).is_err(), "or not all");
    assert_eq!(
        proved(&every()).keys(root, at, &window(Order::Descending, 2)),
        Ok(entries(&["c", "b"])),
        "one that shows more shows those asked for"
    );
    // A member that says the window is full where it is not.
    let mut short = proved(&window(Order::Ascending, 1));
    assert_eq!(
        short.keys(root, at, &window(Order::Ascending, 2)),
        Err(Unproved::Content),
        "and hides what comes after"
    );
    short.leaves_mut().1.as_mut().unwrap().cut = None;
    assert!(short.keys(root, at, &window(Order::Ascending, 1)).is_err());
}

#[test]
fn a_window_is_full_with_what_is_alive_at_the_clock_it_is_read_by() {
    let mut ledger = Ledger::new(ShardState::default());
    let lifetime = Lifetime::Until(Deadline::from_millis(2_500));
    let batch = WriteBatch::new()
        .put_for("a", "a", lifetime)
        .put("b", "b")
        .put("c", "c");
    let _put = ledger.apply(&at_second(1, 1, vec![batch]), &vouchers());
    let first = Window::new(Span::FULL, Order::Ascending, Limit::entries(1));
    let at = Version::new(1);
    let read = |held: &Ledger| {
        let proof = held.prove_keys_at(&first, at).unwrap();
        proof.keys(held.attested(), at, &first)
    };
    assert_eq!(read(&ledger), Ok(entries(&["a"])));
    // The clock moves on, and no version comes.
    let _empty = ledger.apply(&at_second(2, 3, Vec::new()), &vouchers());
    assert_eq!(read(&ledger), Ok(entries(&["b"])), "a is gone");
}

#[test]
fn what_the_shard_still_keeps_is_shown_with_how_long_it_lives() {
    let mut ledger = Ledger::new(ShardState::default());
    let soon = Lifetime::Until(Deadline::from_millis(2_500));
    let batch = WriteBatch::new()
        .put_for("a", "a", soon)
        .put("b", "b")
        .put_for("c", "c", soon)
        .put("d", "d");
    let _put = ledger.apply(&at_second(1, 1, vec![batch]), &vouchers());
    let _empty = ledger.apply(&at_second(2, 3, Vec::new()), &vouchers());
    let at = Version::new(1);
    let shows = |order, limit| {
        let window = Window::new(Span::FULL, order, limit);
        let proof = ledger.prove_keys_at(&window, at).unwrap();
        let vouched = Vouched {
            proof: &proof,
            root: ledger.attested(),
            time: Time::ZERO,
        };
        let kept = vouched.stored(at, &window);
        let shown = kept.unwrap().unwrap();
        let lasting = shown
            .iter()
            .map(|(key, value, lifetime)| (key == value, *lifetime));
        assert!(lasting.clone().all(|(own, _)| own));
        let gone = lasting.filter(|(_, lifetime)| *lifetime == soon).count();
        let keys = shown.iter().flat_map(|(key, ..)| key.clone());
        (String::from_utf8(keys.collect()).unwrap(), gone)
    };
    let one = Limit::entries(1);
    assert_eq!(shows(Order::Ascending, one), ("ab".to_owned(), 1));
    assert_eq!(shows(Order::Descending, one), ("d".to_owned(), 0));
    assert_eq!(shows(Order::Ascending, Limit::NONE), ("abcd".to_owned(), 2));
    assert_eq!(
        shows(Order::Descending, Limit::NONE),
        ("dcba".to_owned(), 2)
    );
    assert_eq!(
        shows(Order::Ascending, Limit::entries(0)),
        (String::new(), 0)
    );

    let proof = ledger.prove_keys(&Span::FULL).unwrap();
    let unread = proof.stored(ledger.attested(), Version::new(9), &every());
    assert_eq!(unread, Ok(None), "not applied yet");
}

#[test]
fn a_proof_of_another_state_or_of_forged_contents_fails() {
    let ledger = ledger();
    let proof = ledger.prove_keys(&Span::FULL).unwrap();
    let other = Ledger::new(ShardState::default()).attested();
    assert_eq!(
        proof.keys(other, Version::new(4), &every()),
        Err(Unproved::Witness(oleaph_crypto::merkle::Invalid::Root)),
        "another root"
    );
    let mut forged = proof.clone();
    forged.leaves_mut().0.contents[0] = b"forged".to_vec();
    assert_eq!(
        forged.keys(ledger.attested(), Version::new(4), &every()),
        Err(Unproved::Content),
        "forged content"
    );
    let mut short = proof.clone();
    let _dropped = short.leaves_mut().0.contents.pop();
    assert_eq!(
        short.keys(ledger.attested(), Version::new(4), &every()),
        Err(Unproved::Content),
        "a content missing"
    );
    let mut later = proof;
    later.summary.version = Version::new(5);
    assert_eq!(
        later.keys(ledger.attested(), Version::new(4), &every()),
        Err(Unproved::Witness(oleaph_crypto::merkle::Invalid::Root)),
        "a forged summary"
    );
    assert_eq!(
        Unproved::Content.to_string(),
        "a leaf's content does not match the witness",
        "display"
    );
}

#[test]
fn pages_of_two_slots_are_two_leaves() {
    let kv = ShardState::default();
    let id = |first: u8| IngressId::new([first; 32]);
    let later = Time::new(u64::try_from(crate::SLOT.as_nanos()).unwrap());
    let mut both = Receipts::new();
    let _first = both.keep(id(4), Time::new(5), &Receipt::Unapplied);
    let _second = both.keep(id(4), later, &Receipt::Forbidden);
    let mut one = Receipts::new();
    let _only = one.keep(id(4), later, &Receipt::Forbidden);
    let root = |receipts: &Receipts| {
        StateTree::of(&kv, (receipts, &Imports::default()), [])
            .unwrap()
            .roots()
    };
    assert_ne!(root(&both), root(&one), "the earlier slot's page counts");
}

/// `change` as a block's command, from the tests' client.
fn graphed(change: oleaph_graph::Change, nonce: u8) -> Vec<u8> {
    let encoded = Command::Graph(change).encode().unwrap();
    order(&ingress(100, nonce, encoded.payload().to_vec()))
}

/// A ledger whose partition 1 holds a vertex with edges of label 2
/// to `edges` others, one in three of them in partition 4, and that
/// vertex.
fn graph_ledger(edges: u8) -> (Ledger, oleaph_graph::GlobalVertexId) {
    // Those before partition 8.
    let middle = oleaph_storage::group::beside(oleaph_graph::Vgp::new(8));
    let own = Span::new("", End::Before(middle.to_vec())).unwrap();
    let shard = Shard::new(SpaceId::DEFAULT, ShardId::FIRST, own, Epoch::new(1));
    let mut ledger = Ledger::new(ShardState::new(shard, KvState::default()));
    let mut added = Vec::new();
    for nonce in 0..=edges {
        let vgp = if nonce % 3 == 2 { 4 } else { 1 };
        let change = oleaph_graph::Change::AddNode {
            vgp: oleaph_graph::Vgp::new(vgp),
            labels: Vec::new(),
        };
        let settled = ledger.apply(&block(1, vec![graphed(change, nonce)]), &vouchers());
        let [
            crate::replica::Settled::Applied(oleaph_shard::Applied::Data(
                oleaph_storage::Outcome::Graphed {
                    answer: oleaph_graph::Answer::Applied(oleaph_graph::Applied::Added(vertex)),
                    ..
                },
            )),
        ] = settled.as_slice()
        else {
            panic!("not added: {settled:?}");
        };
        added.push(*vertex);
    }
    let (&hub, rest) = added.split_first().unwrap();
    for (&to, nonce) in rest.iter().zip(100..) {
        let edge = oleaph_graph::Change::AddEdge(oleaph_graph::Ends::new(
            hub,
            lara_graph::EdgeLabel::new(2),
            to,
        ));
        let _linked = ledger.apply(&block(2, vec![graphed(edge, nonce)]), &vouchers());
    }
    (ledger, hub)
}

fn out_of(vertex: oleaph_graph::GlobalVertexId) -> oleaph_graph::GraphRead {
    oleaph_graph::GraphRead::Neighbors(oleaph_graph::Neighbors::new(
        vertex,
        lara_graph::EdgeLabel::new(2),
        lara_graph::Direction::Outgoing,
    ))
}

#[test]
fn a_proof_of_a_neighbor_read_shows_its_pages_and_no_more() {
    let (ledger, hub) = graph_ledger(30);
    let root = ledger.attested();
    let read = out_of(hub);
    let proof = round_trip(&ledger.prove(&Claim::Graph(read)).unwrap());
    let found = proof.graph(root, &read).unwrap();
    let Ok(oleaph_graph::Found::Neighbors(found)) = found else {
        panic!("neighbors: {found:?}");
    };
    assert_eq!(found.len(), 30, "every edge: {found:?}");
    let far = found
        .iter()
        .filter(|vertex| vertex.vgp() == oleaph_graph::Vgp::new(4));
    assert_eq!(far.count(), 10, "through the ghosts of partition 4");
    let paged = proof.paged();
    assert!(paged.shown() > 0, "the pages read");
    // A page taken away, or changed, no longer reads.
    for at in 0..paged.shown() {
        let fewer = proof.showing(paged.without(at));
        assert!(fewer.graph(root, &read).is_err(), "without {at}");
        let changed = proof.showing(paged.changed(at));
        assert!(changed.graph(root, &read).is_err(), "changed {at}");
    }
    // Another state's root.
    let mut other = Ledger::new(ShardState::default());
    let _put = other.apply(
        &block(1, vec![command(WriteBatch::new().put("a", "1"), 1)]),
        &vouchers(),
    );
    assert!(
        proof.graph(other.attested(), &read).is_err(),
        "another root"
    );
}

#[test]
fn a_partition_a_shard_does_not_hold_is_proved_absent() {
    let (ledger, hub) = graph_ledger(3);
    let root = ledger.attested();
    let elsewhere =
        oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(9), lara_graph::NodeId::new(0));
    let absent = round_trip(&ledger.prove(&Claim::Graph(out_of(elsewhere))).unwrap());
    assert_eq!(
        absent.graph(root, &out_of(elsewhere)),
        Ok(Err(oleaph_graph::Refusal::Unheld(oleaph_graph::Vgp::new(
            9
        )))),
        "not held"
    );
    assert_eq!(absent.paged().shown(), 0, "no page to show");
    // No page shows that a vertex is not there, so members are to agree on it.
    let gone =
        oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(5), lara_graph::NodeId::new(0));
    let untold = ledger.prove(&Claim::Graph(out_of(gone))).unwrap();
    assert_eq!(
        untold.graph(root, &out_of(gone)),
        Err(Unproved::Content),
        "not there"
    );
    // Nor does that proof say a held partition is absent.
    assert!(
        absent.graph(root, &out_of(hub)).is_err(),
        "the hub's partition is held"
    );
    // A proof of absence that shows pages too proves nothing.
    let held = ledger.prove(&Claim::Graph(out_of(hub))).unwrap();
    let padded = absent.showing(absent.paged().with_pages_of(held.paged()));
    assert!(padded.paged().shown() > 0, "pages to pad it with");
    assert_eq!(
        padded.graph(root, &out_of(elsewhere)),
        Err(Unproved::Content),
        "pages of a partition it says is absent"
    );
}

#[test]
fn a_proof_tells_a_receipt_from_its_absence() {
    let ledger = ledger();
    let root = ledger.attested();
    let applied = ingress(
        100,
        9,
        Command::Kv(WriteBatch::new().delete("b"))
            .encode()
            .unwrap()
            .payload()
            .to_vec(),
    );
    let proof = round_trip(
        &ledger
            .prove(&Claim::Receipt(applied.id(), applied.expiry()))
            .unwrap(),
    );
    let Ok(Lookup::Settled(Receipt::Data(_))) = proof.status(root, applied.id(), applied.expiry())
    else {
        panic!("settled");
    };
    let unknown = ingress(100, 77, Vec::new());
    let absent = ledger
        .prove(&Claim::Receipt(unknown.id(), unknown.expiry()))
        .unwrap();
    assert_eq!(
        absent.status(root, unknown.id(), Time::new(100)),
        Ok(Lookup::Pending),
        "may yet"
    );
    assert_eq!(
        absent.status(root, unknown.id(), Time::new(1)),
        Ok(Lookup::Expired),
        "too late"
    );
    assert!(
        absent.status(root, applied.id(), applied.expiry()).is_err(),
        "a proof of one ingress says nothing of another"
    );
    assert_eq!(absent.summary().clock(), Time::new(2), "the ledger's clock");
}

/// `command` as a block's command, from the tests' client, with nonce
/// `nonce`.
fn ordered(command: Command, nonce: u8) -> Vec<u8> {
    order(&ingress(
        100,
        nonce,
        command.encode().unwrap().payload().to_vec(),
    ))
}

/// Transaction `id`, alone on the shard, which writes `d` past version
/// 4, prepared.
fn alone(id: TxnId) -> Prepare {
    let mut draft = Draft::new(Version::new(4));
    draft.put("d", "d");
    let primary = Primary::new(SpaceId::DEFAULT, "a");
    let part = draft.into_part(SpaceId::DEFAULT);
    Prepare::alone(id, primary, Deadline::from_millis(1_000), part).unwrap()
}

#[test]
fn a_transaction_is_proved_at_an_earlier_height_until_it_comes_further() {
    let mut ledger = ledger();
    let (id, unknown) = (TxnId::new(7), TxnId::new(8));
    let prepare = Command::Prepare(alone(id));
    let _prepared = ledger.apply(&block(3, vec![ordered(prepare, 20)]), &vouchers());
    let (locked, root) = (ledger.height(), ledger.attested());
    let _applied = ledger.apply(&block(4, Vec::new()), &vouchers());
    assert_ne!(ledger.height(), locked, "it moved on");
    let [known, absent] = [id, unknown].map(|txn| {
        ledger
            .prove_back(locked, &Claim::Txn(txn))
            .unwrap()
            .unwrap()
    });
    assert_eq!(
        known.txn(root, id),
        Ok(ledger.state().kv().standing(id)),
        "prepared, then as now"
    );
    assert_eq!(absent.txn(root, unknown), Ok(None), "unknown then");
    let primary = Primary::new(SpaceId::DEFAULT, "a");
    let decide = Decide::new(id, primary, Deadline::from_millis(1_000), Decision::Abort);
    let decide = ordered(Command::Decide(decide), 21);
    let _aborted = ledger.apply(&block(5, vec![decide]), &vouchers());
    let came_further = ledger.prove_back(locked, &Claim::Txn(id)).unwrap();
    assert_eq!(came_further, None, "decided since");
}

#[test]
fn a_proof_shows_how_far_a_transaction_came() {
    let mut ledger = ledger();
    let id = TxnId::new(7);
    let primary = Primary::new(SpaceId::DEFAULT, "a");
    let deadline = Deadline::from_millis(1_000);
    let prepare = alone(id);
    let outline = prepare.outline().digest();
    let digest = prepare.part().digest().unwrap();
    let _prepared = ledger.apply(
        &block(3, vec![ordered(Command::Prepare(prepare), 20)]),
        &vouchers(),
    );
    let proof = round_trip(&ledger.prove(&Claim::Txn(id)).unwrap());
    let prepared = Standing::new(
        primary.clone(),
        deadline,
        Stage::Prepared {
            outline,
            part: digest,
            turn: 0,
            moments: Moments::past(Deadline::from_nanos(3)),
        },
    );
    assert_eq!(
        ledger.afresh(),
        ledger.attested(),
        "the tree follows the prepare"
    );
    assert_eq!(
        proof.txn(ledger.attested(), id),
        Ok(Some(prepared)),
        "prepared"
    );
    assert!(
        proof
            .keys(ledger.attested(), Version::new(4), &every())
            .is_err(),
        "a proof of a transaction shows no keys"
    );
    assert!(
        proof.txn(ledger.attested(), TxnId::new(8)).is_err(),
        "nor another transaction"
    );
    let before = ledger.prove_keys_at(&every(), Version::new(4)).unwrap();
    assert_eq!(
        before.keys(ledger.attested(), Version::new(4), &every()),
        Ok(entries(&["a", "c"])),
        "the transaction is not a key"
    );
    let decide = Decide::new(
        id,
        primary.clone(),
        deadline,
        Decision::Commit(Moments::since(Deadline::ZERO)),
    );
    let _decided = ledger.apply(
        &block(4, vec![ordered(Command::Decide(decide), 21)]),
        &vouchers(),
    );
    let committed = Standing::new(
        primary,
        deadline,
        Stage::Decided {
            outline: Some(outline),
            decided: Decided::Committed(Stamp::new(Version::new(6), Deadline::from_nanos(4))),
        },
    );
    let root = ledger.attested();
    assert_eq!(
        ledger.prove(&Claim::Txn(id)).unwrap().txn(root, id),
        Ok(Some(committed)),
        "committed"
    );
    assert_eq!(ledger.afresh(), root, "the tree follows the decision");
    let fence = Command::Collect(Collect::Fence(Deadline::from_millis(2_000)));
    let forget = Command::Collect(Collect::Forget(Deadline::from_millis(2_000)));
    // Long past the deadline: a shard forgets no decision sooner.
    let late = 400_000_000_000_000;
    let steps = [(fence, 22), (forget, 23)].map(|(step, nonce)| {
        order(&ingress(
            late,
            nonce,
            step.encode().unwrap().payload().to_vec(),
        ))
    });
    let _collected = ledger.apply(&block(late, steps.to_vec()), &vouchers());
    let collected = ledger.attested();
    assert_eq!(
        ledger.prove(&Claim::Txn(id)).unwrap().txn(collected, id),
        Ok(None),
        "forgotten"
    );
    assert_eq!(ledger.afresh(), collected, "the tree follows forgetting");
    let other = TxnId::new(9);
    assert_eq!(
        ledger
            .prove(&Claim::Txn(other))
            .unwrap()
            .txn(collected, other),
        Ok(None),
        "never known"
    );
}

#[test]
fn a_proof_names_the_shard_a_span_strays_from() {
    let mut state = ShardState::new(shard(), KvState::new(Retention::new(NonZeroU64::MIN)));
    let (halves, _right) = state
        .split(
            &Split::new("m", ShardId::new(2), Epoch::ZERO),
            oleaph_storage::Memory::default(),
        )
        .unwrap()
        .unwrap();
    let ledger = Ledger::new(state);
    let proof = ledger.prove_keys(&one(b"x")).unwrap();
    assert_eq!(
        proof.keys(ledger.attested(), Version::ZERO, &only(b"x")),
        Ok(Keys::Misrouted(halves.left().clone())),
        "outside the left half"
    );
    assert_eq!(
        newest(&ledger, &["a", "x"]).newest(ledger.attested(), &named(&["a", "x"])),
        Ok(Keys::Misrouted(halves.left().clone())),
        "one of the keys is"
    );
}
