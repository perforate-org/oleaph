//! What a change of the format of an app's data does to what it keeps.

use oleaph_data::{Format, Map};
use oleaph_storage::{
    AppName, Command, Deadline, Digest, Editions, Install, KvState, Lifetime, Lineup, Listed,
    Outcome, Revision, Snag, Sure as _, Version, WriteBatch, Writing, keep_module,
};

use super::{GUEST, interpreting};

fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// `key` of a map, as the shop's.
fn of_shop(key: &[u8]) -> Vec<u8> {
    [b"app/shop/", key].concat()
}

fn waits() -> Map<String, u64> {
    Map::named("waits")
}

fn orders() -> Map<u64, String> {
    Map::named("orders")
}

fn apply(state: &mut KvState, version: u64, command: Command) {
    interpreting();
    let ended = state.apply(Version::new(version), command).sure();
    assert_eq!(ended, Outcome::Committed(Version::new(version)));
}

/// A shard where the shop kept `entries` in the first format, and is to write
/// that of the change 4 now.
fn switched(entries: &[(Vec<u8>, &[u8])]) -> KvState {
    // Before the app is there, which alone writes there from then on.
    switched_with(
        entries
            .iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(of_shop(key), value.to_vec())
            }),
    )
}

/// The same where the shop kept what `batch` writes.
fn switched_with(batch: WriteBatch) -> KvState {
    let mut state = KvState::default();
    apply(&mut state, 1, Command::Kv(batch));
    keep_module(Digest::component(GUEST), GUEST.to_vec().into());
    let runs = |writing| {
        let editions = Editions::new(Digest::component(GUEST)).writes(writing);
        let apps = [(shop(), Listed::Recorded(editions))].into();
        Command::Install(Install::Versions(Lineup::new(Revision::new(1), apps)))
    };
    apply(&mut state, 2, runs(Writing::FIRST));
    apply(
        &mut state,
        3,
        runs(Writing::FIRST.stamped().switched(Format::new(4))),
    );
    state
}

/// Has the shard go on until none of the shop's values is left, or it stops:
/// what it stopped at, and why.
fn rewritten(state: &mut KvState) -> Option<(Snag, Vec<u8>)> {
    for version in 4..16 {
        let (_, left) = state.rewritings().next()?;
        if let Some(stopped) = left.stopped() {
            return Some((stopped.at().clone(), stopped.reason().to_vec()));
        }
        let step = Install::Rewriting(shop());
        apply(state, version, Command::Install(step));
    }
    panic!("it never ends");
}

fn kept(state: &KvState, key: &[u8]) -> Option<Vec<u8>> {
    let kept = state.get(&of_shop(key)).sure();
    kept.map(std::borrow::Cow::into_owned)
}

#[test]
fn an_app_s_values_come_to_its_newest_format() {
    let ann = waits().key(&"ann".to_owned());
    let order = orders().key(&7);
    let mut state = switched(&[(ann.clone(), b"3"), (order.clone(), b"tea")]);
    assert_eq!(rewritten(&mut state), None);
    assert_eq!(
        kept(&state, &ann).as_deref(),
        Some(b"\xC1\x023000".as_slice())
    );
    assert_eq!(
        kept(&state, &order).as_deref(),
        Some(b"\xC1\x03tea".as_slice()),
        "as it was, but visited"
    );
    let ordered = Map::<(String, u64), u8>::named("ordered").key(&("tea".to_owned(), 7));
    assert_eq!(kept(&state, &ordered).as_deref(), Some(b"1".as_slice()));
    assert_eq!(
        kept(&state, b"waited").as_deref(),
        Some(b"1".as_slice()),
        "once for the space"
    );
}

#[test]
fn a_visit_that_fails_leaves_the_value_as_it_is() {
    let order = orders().key(&7);
    let mut state = switched(&[(order.clone(), b"")]);
    let (at, why) = rewritten(&mut state).unwrap();
    assert_eq!(at, Snag::Value(of_shop(&order)));
    assert_eq!(String::from_utf8(why).unwrap(), "an order of nothing");
    assert_eq!(kept(&state, &order).as_deref(), Some(b"".as_slice()));
}

#[test]
fn a_value_in_another_format_lives_as_long_as_it_did() {
    let ann = of_shop(&waits().key(&"ann".to_owned()));
    let ends = Lifetime::Until(Deadline::from_millis(9_000));
    let mut state = switched_with(WriteBatch::new().put_for(ann.clone(), b"3", ends));
    assert_eq!(rewritten(&mut state), None);
    let stored = state.latest().stored(&ann).sure();
    assert_eq!(stored, Some((b"\xC1\x023000".to_vec(), ends)));
}
