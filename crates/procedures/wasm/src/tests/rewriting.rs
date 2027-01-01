//! What a change of the format of an app's data does to what it keeps.

use oleaph_data::{Format, Map, Path, Standard, unmarked};
use oleaph_storage::{
    AppName, Call, Command, Deadline, Digest, Editions, Install, KvState, Lifetime, Lineup, Listed,
    Outcome, Revision, Snag, Sure as _, Version, WriteBatch, Writing, keep_module,
};

use super::{GUEST, interpreting, told};

/// The same app with a volume that changed.
const DUMPING: &[u8] = include_bytes!("../../tests/dump-guest.wasm");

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
    let mut state = opened_with(batch, GUEST);
    switch(&mut state, 3, GUEST);
    state
}

/// A shard where the shop kept what `batch` writes, and is `app`, which writes the first format.
fn opened_with(batch: WriteBatch, app: &[u8]) -> KvState {
    let mut state = KvState::default();
    apply(&mut state, 1, Command::Kv(batch));
    keep_module(Digest::component(app), app.to_vec().into());
    apply(&mut state, 2, runs(Writing::FIRST, app));
    state
}

/// Has the shop, which is `app`, write the format of the change 4 from `version` on.
fn switch(state: &mut KvState, version: u64, app: &[u8]) {
    let newest = Writing::FIRST.stamped().switched(Format::new(4));
    apply(state, version, runs(newest, app));
}

/// The shop's `app`, which writes as `writing` says.
fn runs(writing: Writing, app: &[u8]) -> Command {
    let editions = Editions::new(Digest::component(app)).writes(writing);
    let apps = [(shop(), Listed::Recorded(editions))].into();
    Command::Install(Install::Versions(Lineup::new(Revision::new(1), apps)))
}

/// What the shop's `procedure` replies.
fn asked(state: &mut KvState, at: (u64, u64), procedure: &str, args: &[&str]) -> String {
    let args = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
    let call = Call::app(shop(), procedure.as_bytes().to_vec(), Vec::new(), args);
    told(state, at, call)
}

/// Has the shard go on until none of the shop's values is left, or it stops:
/// what it stopped at, and why.
fn rewritten(state: &mut KvState) -> Option<(Snag, Vec<u8>)> {
    for version in 20..40 {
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

#[test]
fn records_are_written_again_and_live_as_long_as_they_did() {
    let mut state = opened_with(WriteBatch::new(), GUEST);
    for (at, said) in [
        ((3, 1_000), ["tea", "cake"].as_slice()),
        ((4, 5_000), &["milk"]),
    ] {
        let _none = asked(&mut state, at, "utter", said);
    }
    let page = Path::named("said").holding::<u32, Vec<u8>>(Standard::Journal);
    let page = of_shop(&page.key(&0));
    let held = |of: &KvState| {
        let (value, ends) = of.latest().stored(&page).sure().unwrap();
        (unmarked(&value).unwrap().0, ends)
    };
    let (format, ends) = held(&state);
    assert_eq!(format, Format::FIRST);
    assert!(matches!(ends, Lifetime::Until(_)), "{ends:?}");
    switch(&mut state, 5, GUEST);
    let said = "[(0, \"tea!\"), (1, \"cake!\"), (2, \"milk!\")]";
    assert_eq!(asked(&mut state, (6, 6_000), "heard", &[]), said);
    assert_eq!(rewritten(&mut state), None);
    assert_eq!(held(&state), (Format::new(2), ends));
    assert_eq!(asked(&mut state, (41, 7_000), "heard", &[]), said);
    assert_eq!(asked(&mut state, (42, 90_000), "heard", &[]), "[]");
}

/// A shard where the shop kept a volume of `pages`, each of sevens, before any
/// change, and is to write that of the change 4 now.
fn dumped(pages: u32) -> KvState {
    let dump = Path::named("dump").holding::<u32, Vec<u8>>(Standard::Volume);
    let extent = [&[1], pages.to_le_bytes().as_slice(), &[0; 4]].concat();
    let batch = WriteBatch::new().put(of_shop(dump.prefix()), extent);
    let batch = (0..pages).fold(batch, |batch, page| {
        batch.put(of_shop(&dump.key(&page)), vec![7; 4096])
    });
    let mut state = opened_with(batch, DUMPING);
    switch(&mut state, 3, DUMPING);
    state
}

//= docs/apps.md#change-what-a-volume-holds
//# The volume is to end within its first 16 MiB.
#[test]
fn a_volume_of_16_mib_is_written_again_by_one_call() {
    let mut state = dumped(4096);
    assert_eq!(asked(&mut state, (4, 0), "dumped", &[]), "[8, 8]");
    assert_eq!(rewritten(&mut state), None);
    assert_eq!(asked(&mut state, (41, 0), "dumped", &[]), "[8, 8]");

    let mut larger = dumped(4097);
    let (_, why) = rewritten(&mut larger).unwrap();
    let why = String::from_utf8(why).unwrap();
    assert_eq!(why, "a volume of more than 16 MiB is not rewritten at once");
}
