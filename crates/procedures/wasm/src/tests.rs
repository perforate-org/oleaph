mod cached;
mod edits;
mod engine;
mod fuel;
mod graph;
mod logs;
mod packed;
mod results;

use std::borrow::Cow;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use oleaph_rates::Rules;
use oleaph_storage::{
    Access, Allowance, Body, Call, Command, Deadline, Digest, Fuel, Heap, Install, Interpreted,
    Kind, KvState, Language, Need, Noted, Outcome, Parameter, Recipient, Said, Stamp, Uncatalogued,
    Version, catalog, interpret_with, limits,
};

use super::components::depth::counted;
use super::{Limits, Wasm};

/// The procedures of `tests/guest/src/lib.rs`, built by its `build.sh`.
const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

/// Every test of this process runs procedures with the same interpreter:
/// 4 MiB of memory, four calls at once.
fn interpreting() {
    let wasm = Wasm::new(Limits::new(4 << 20, NonZeroU32::new(4).unwrap())).unwrap();
    let _given = interpret_with(Language::Wasm, Arc::new(wasm));
}

fn call(procedure: &str, names: &[&str], args: &[&str]) -> Call {
    let words = |words: &[&str]| words.iter().map(|word| word.as_bytes().to_vec()).collect();
    Call::procedure(
        Digest::component(GUEST),
        procedure.as_bytes().to_vec(),
        words(names),
        words(args),
    )
    .with_body(GUEST.to_vec())
}

/// `outcome` but for the fuel it burned, which is the interpreter's own to test.
fn unmetered(mut outcome: Outcome) -> Outcome {
    if let Outcome::Called { burned, .. } = &mut outcome {
        *burned = 0;
    }
    outcome
}

fn apply(state: &mut KvState, version: u64, call: Call) -> Outcome {
    interpreting();
    let outcome = state.apply(Version::new(version), Command::Call(call));
    unmetered(outcome.unwrap_or_else(|never| match never {}))
}

fn called(at: u64, reply: &[u8]) -> Outcome {
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Replied(reply.to_vec()),
        burned: 0,
    }
}

/// What a call that failed, and so wrote nothing, came to.
fn failed(at: u64, reply: &[u8]) -> Outcome {
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Failed(reply.to_vec()),
        burned: 0,
    }
}

/// `outcome`, of a call the shard answered with its clock at `moment`.
fn at_moment(moment: u64, outcome: Outcome) -> Outcome {
    let Outcome::Called { at, reply, .. } = outcome else {
        panic!("{outcome:?}");
    };
    Outcome::Called {
        at: Stamp::new(at.version(), Deadline::from_millis(moment)),
        reply,
        burned: 0,
    }
}

/// The reply of `procedure` run on a new state.
fn run(procedure: &str, names: &[&str], args: &[&str]) -> Outcome {
    apply(&mut KvState::default(), 1, call(procedure, names, args))
}

#[test]
fn a_procedure_replies_with_its_arguments() {
    assert_eq!(run("echo", &[], &["a", "b"]), called(0, b"ab"));
}

#[test]
fn a_procedure_sees_its_own_writes_and_the_next_sees_them_too() {
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call("set-get", &["k"], &["v"])),
        called(1, b"v")
    );
    assert_eq!(
        apply(&mut state, 2, call("add", &["k"], &["5"])),
        called(2, b"5")
    );
    assert_eq!(
        apply(&mut state, 3, call("add", &["k"], &["-2"])),
        called(3, b"3"),
        "the sum of the call before"
    );
    assert_eq!(
        apply(&mut state, 4, call("take", &["k"], &[])),
        called(4, b"v")
    );
    assert_eq!(
        apply(&mut state, 5, call("take", &["k"], &[])),
        called(4, b""),
        "taken"
    );
}

/// The reply of `call`, which commits as `version` at `moment`.
fn replied(state: &mut KvState, (version, moment): (u64, u64), call: Call) -> Vec<u8> {
    interpreting();
    let at = Deadline::from_millis(moment);
    let outcome = state
        .apply_at(Version::new(version), at, Command::Call(call))
        .unwrap_or_else(|never| match never {});
    let Outcome::Called {
        reply: Interpreted::Replied(reply),
        ..
    } = outcome
    else {
        panic!("not a reply: {outcome:?}");
    };
    reply
}

//= docs/app-data.md#values-that-expire
//# After that time the key holds nothing
#[test]
fn a_value_put_to_expire_lives_until_then() {
    let mut state = KvState::default();
    let mut reply = |at, call| replied(&mut state, at, call);
    let lend = |value| call("lend", &["n"], &[value, "50"]);
    let held = || call("add", &["n"], &["0", ""]);
    assert_eq!(reply((1, 1_000), lend("7")), b"");
    assert_eq!(reply((2, 1_049), held()), b"7", "it lives");
    assert_eq!(
        reply((3, 1_050), held()),
        b"0",
        "gone once its time is over, though it was added to"
    );
    assert_eq!(reply((4, 1_050), lend("8")), b"0", "what it held");
    assert_eq!(reply((5, 1_060), call("set-get", &["n"], &["9"])), b"9");
    assert_eq!(reply((6, 9_000), held()), b"9", "a later put has it last");
}

/// The reply of `call`, as text.
fn told(state: &mut KvState, at: (u64, u64), call: Call) -> String {
    String::from_utf8(replied(state, at, call)).unwrap()
}

//= docs/app-data.md#set
//# each post has a set of its own
#[test]
fn a_set_holds_each_thing_once_and_apart_for_each_key() {
    let mut state = KvState::default();
    let mut version = 0;
    let mut likes = |post, does, who| {
        version += 1;
        told(
            &mut state,
            (version, 0),
            call("likes", &[""], &[post, does, who]),
        )
    };
    assert_eq!(likes("p1", "insert", "bob"), "true bob bob");
    assert_eq!(likes("p1", "insert", "ann"), "true ann,bob bob,ann");
    assert_eq!(likes("p1", "insert", "bob"), "false ann,bob bob,ann");
    assert_eq!(likes("p1", "insert", "cat"), "true ann,bob cat,bob");
    assert_eq!(likes("p2", "contains", "bob"), "false  ", "another post's");
    assert_eq!(likes("p1", "contains", "bob"), "true ann,bob cat,bob");
    assert_eq!(likes("p1", "remove", "bob"), "true ann,cat cat,ann");
    assert_eq!(likes("p1", "remove", "bob"), "false ann,cat cat,ann");
}

#[test]
fn a_cell_holds_one_value_for_each_key() {
    let mut state = KvState::default();
    let mut version = 0;
    let mut views = |moment, page, args: [&str; 2]| {
        version += 1;
        let [to, lent] = args;
        told(
            &mut state,
            (version, moment),
            call("views", &[""], &[page, to, lent]),
        )
    };
    assert_eq!(views(0, "a", ["-1", ""]), "None");
    assert_eq!(views(0, "a", ["2", "0"]), "Some(2)", "added to nothing");
    assert_eq!(views(0, "a", ["3", "0"]), "Some(5)", "added");
    assert_eq!(views(0, "b", ["-1", ""]), "None", "another page's");
    assert_eq!(views(0, "a", ["9", "-1"]), "Some(5)", "what it held");
    assert_eq!(views(0, "a", ["7", "50"]), "Some(9)", "lent");
    assert_eq!(views(49, "a", ["-1", ""]), "Some(7)");
    assert_eq!(views(50, "a", ["-1", ""]), "None", "gone");
    assert_eq!(views(50, "a", ["4", "-1"]), "None");
    assert_eq!(views(50, "a", ["0", ""]), "Some(4)", "taken");
    assert_eq!(views(50, "a", ["-1", ""]), "None");
}

//= docs/app-data.md#volume
//# read and written at any byte
#[test]
fn a_volume_is_read_and_written_at_any_byte() {
    let mut state = KvState::default();
    let mut version = 0;
    let mut volume = |args: &[&str]| {
        version += 1;
        told(&mut state, (version, 0), call("volume", &[""], args))
    };
    assert_eq!(volume(&["4093", "abcdef", "4095"]), "cdef\0\0");
    assert_eq!(
        volume(&["0", "xy", "4094"]),
        "bc",
        "what a call before wrote"
    );
    assert_eq!(volume(&["8190", "xyz", "0"]), "refused: out of bounds");
    assert_eq!(
        volume(&["0", "xyz", "4094"]),
        "bcd",
        "nothing of it is kept"
    );
}

#[test]
fn a_journal_and_a_queue_go_on_from_call_to_call() {
    let mut state = KvState::default();
    let mut version = 0;
    let mut records = |args: &[&str]| {
        version += 1;
        told(&mut state, (version, 0), call("records", &[""], args))
    };
    assert_eq!(
        records(&["1", "a", "b", "c"]),
        r#"0..3 [(0, "a"), (1, "b"), (2, "c")] ["a"] 2"#
    );
    assert_eq!(
        records(&["2", "d", "e"]),
        r#"3..5 [(1, "b"), (2, "c"), (3, "d"), (4, "e")] ["b", "c"] 2"#
    );
    assert_eq!(
        records(&["9"]),
        r#"5..5 [(1, "b"), (2, "c"), (3, "d"), (4, "e")] ["d", "e"] 0"#
    );
}

//= docs/app-data.md#map
//# A map is sorted by its keys, so it also gives its two ends and clears a
//# part of itself
#[test]
fn a_map_gives_its_ends_and_removes_a_range() {
    let ends = |args: &[&str]| told(&mut KvState::default(), (1, 0), call("ends", &[""], args));
    assert_eq!(ends(&["c", "a", "e", "b", "d"]), "a e true 2 1");
    assert_eq!(ends(&["a", "b", "c"]), "a c true 1 0");
    assert_eq!(ends(&["a"]), "a none false 0 0", "one is both");
    assert_eq!(ends(&[]), "none none true 0 0");
    let mut state = KvState::default();
    let elsewhere = call("ends", &["elsewhere"], &[]);
    assert_eq!(told(&mut state, (1, 0), elsewhere), "refused: undeclared");
}

#[test]
fn an_add_refuses_what_is_no_integer_or_would_overflow() {
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call("set-get", &["k"], &["v"])),
        called(1, b"v")
    );
    assert_eq!(
        apply(&mut state, 2, call("add", &["k"], &["1", ""])),
        called(1, b"refused: not an integer")
    );
    let most = i64::MAX.to_string();
    assert_eq!(
        apply(&mut state, 3, call("add", &["k"], &[&most])),
        called(3, most.as_bytes())
    );
    assert_eq!(
        apply(&mut state, 4, call("add", &["k"], &["1"])),
        called(3, b"refused: overflow")
    );
}

#[test]
fn entries_list_a_prefixs_keys_in_order() {
    assert_eq!(run("entries", &["k"], &[]), called(1, b"kaakbb"));
}

#[test]
fn entries_back_list_the_last_of_a_prefixs_keys_first() {
    let mut state = KvState::default();
    let _written = apply(&mut state, 1, call("entries", &["k"], &[]));
    let _beside = apply(&mut state, 2, call("entries", &["l"], &[]));
    let mut listed =
        |at, wrote: &[&str]| apply(&mut state, at, call("entries-back", &["k"], wrote));
    assert_eq!(listed(3, &[]), called(2, b"kcckbb"));
    assert_eq!(
        listed(4, &["d"]),
        called(4, b"kddkcc"),
        "its own writes too"
    );
}

#[test]
fn a_call_that_declares_the_empty_prefix_reaches_every_key() {
    assert_eq!(run("entries", &[""], &[]), called(1, b"aabb"));
    assert_eq!(run("stray", &[""], &[]), called(0, b""), "nothing stray");
}

#[test]
fn an_app_names_its_keys_from_its_area_and_reaches_all_of_it_by_default() {
    use oleaph_storage::AppName;
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    interpreting();
    let _installed = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    let of_shop = |prefixes: &[&[u8]]| {
        Call::app(
            shop.clone(),
            b"entries".to_vec(),
            prefixes.iter().map(|prefix| prefix.to_vec()).collect(),
            Vec::new(),
        )
    };
    assert_eq!(
        apply(&mut state, 2, of_shop(&[])),
        called(2, b"aabb"),
        "keys named from the area, all of it declared"
    );
    assert_eq!(
        state.get(b"app/shop/c").unwrap().as_deref(),
        Some(&b"c"[..])
    );
    assert_eq!(state.get(b"c").unwrap(), None, "nothing outside it");
    assert_eq!(
        apply(&mut state, 3, of_shop(&[b"k"])),
        called(3, b"kaakbb"),
        "a prefix of the area"
    );
    assert!(state.get(b"app/shop/kc").unwrap().is_some());
}

#[test]
fn an_app_reaches_keys_outside_its_area_as_its_space_grants() {
    use oleaph_storage::{Abort, AppName, Grants, WriteBatch};
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let command = |held: &mut KvState, version: u64, command: Command| {
        interpreting();
        held.apply(Version::new(version), command)
            .unwrap_or_else(|never| match never {})
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(&mut state, 1, Command::Install(install));
    let user = WriteBatch::new().put(b"users/1".to_vec(), b"ada".to_vec());
    let _user = command(&mut state, 2, Command::Kv(user));
    let share = || {
        Call::app(shop.clone(), b"share".to_vec(), Vec::new(), Vec::new())
            .with_shared(vec![b"users/".to_vec()])
    };
    assert_eq!(
        command(&mut state, 3, Command::Call(share())),
        Outcome::Aborted(Abort::Ungranted),
        "not granted"
    );
    let grants = "write:users/".parse::<Grants>().unwrap();
    let _granted = command(
        &mut state,
        4,
        Command::Install(Install::Grants {
            app: shop.clone(),
            grants,
        }),
    );
    assert_eq!(apply(&mut state, 5, share()), called(5, b"adaada22"));
    assert_eq!(state.get(b"users/1").unwrap(), None, "moved");
    assert_eq!(
        state.get(b"users/2").unwrap().as_deref(),
        Some(&b"ada"[..]),
        "as it is, outside the area"
    );
    let undeclared = Call::app(shop.clone(), b"share".to_vec(), Vec::new(), Vec::new());
    assert_eq!(
        apply(&mut state, 6, undeclared),
        called(5, b"refused: undeclared"),
        "granted, but not declared"
    );
    let by_digest = call("share", &[""], &[]);
    assert_eq!(
        apply(&mut state, 7, by_digest),
        called(5, b"refused: undeclared"),
        "a call by digest has no area to be outside of"
    );
    let lend = Call::app(
        shop,
        b"lend".to_vec(),
        Vec::new(),
        vec![b"eve".to_vec(), b"50".to_vec()],
    )
    .with_shared(vec![b"users/".to_vec()]);
    assert_eq!(replied(&mut state, (8, 1_000), lend), b"");
    let held = |after: &KvState, moment| {
        let view = after.latest_by(Deadline::from_millis(moment));
        view.get(b"users/1").unwrap().map(Cow::into_owned)
    };
    assert_eq!(held(&state, 1_049).as_deref(), Some(&b"eve"[..]), "lent");
    assert_eq!(held(&state, 1_050), None, "gone once its time is over");
    let clear = |access| {
        Call::app(
            "shop".parse().unwrap(),
            b"clear-users".to_vec(),
            Vec::new(),
            Vec::new(),
        )
        .with_shared(vec![b"users/".to_vec()])
        .with_access(access)
    };
    let mut told = |at, access| told(&mut state, at, clear(access));
    assert_eq!(told((9, 2_000), Access::Read), "refused: read-only");
    assert_eq!(told((10, 2_000), Access::Write), "2", "and none that ended");
    assert_eq!(told((11, 2_000), Access::Write), "0");
    assert_eq!(
        told((12, 2_000), Access::Read),
        "refused: read-only",
        "though there is nothing to remove"
    );
}

//= docs/app-data.md#what-an-app-keeps
//# Everything a call writes applies together, or not at all when it fails.
//= docs/storage.md#oleaph-storage
//# an app can change it in the same transaction as the rest of its data
//= docs/apps.md#call-an-app-over-http
//# `422` when it fails, in which case nothing is written
#[test]
fn a_failed_procedure_writes_nothing() {
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call("write-then-fail", &["k"], &[])),
        failed(0, b"failed on purpose")
    );
    assert_eq!(
        apply(&mut state, 2, call("take", &["k"], &[])),
        called(0, b""),
        "the failed write"
    );
}

//= docs/apps.md#call-an-app-over-http
//# `key` is a prefix of the keys that the call may touch
#[test]
fn a_procedure_reaches_only_the_prefixes_it_declares() {
    assert_eq!(run("stray", &["k"], &[]), called(0, b"refused: undeclared"));
}

#[test]
fn a_query_may_not_write() {
    let query = call("set-get", &["k"], &["v"]).with_access(Access::Read);
    assert_eq!(
        apply(&mut KvState::default(), 1, query),
        called(0, b"refused: read-only")
    );
}

#[test]
fn the_clock_is_the_shards() {
    interpreting();
    let outcome = KvState::default()
        .apply_at(
            Version::new(1),
            Deadline::from_millis(1_234),
            Command::Call(call("now", &[], &[])),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(unmetered(outcome), at_moment(1_234, called(1, b"1234")));
}

#[test]
fn a_procedure_knows_who_made_its_call() {
    use oleaph_crypto::Principal;
    use oleaph_storage::{AppName, Caller};
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    interpreting();
    let _installed = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    let by =
        |caller| Call::app(shop.clone(), b"caller".to_vec(), Vec::new(), Vec::new()).by(caller);
    let signer = Principal::from_bytes(b"signer").unwrap();
    assert_eq!(
        apply(&mut state, 2, by(Caller::Anonymous)),
        called(1, b"anonymous")
    );
    assert_eq!(
        apply(&mut state, 3, by(Caller::Principal(signer))),
        called(1, b"principal signer")
    );
    assert_eq!(apply(&mut state, 4, by(Caller::Shard)), called(1, b"shard"));
    let bot = Caller::Daemon("bot".parse().unwrap());
    assert_eq!(apply(&mut state, 5, by(bot)), called(1, b"daemon bot"));
}

#[test]
fn a_nan_is_canonical() {
    assert_eq!(
        run("nan", &[], &[]),
        called(0, &0x7FF8_0000_0000_0000_u64.to_be_bytes()),
        "the canonical quiet NaN, whatever the machine makes"
    );
}

#[test]
fn a_procedure_runs_until_its_fuel_ends() {
    assert_eq!(
        run("spin", &[], &[]),
        failed(0, b"ERR the procedure ran out of fuel")
    );
}

#[test]
fn a_call_burns_no_more_fuel_than_its_shard_gives() {
    let mut state = KvState::default();
    let _starved = state
        .apply(
            Version::new(1),
            Command::Install(Install::Fuel(Fuel::new(100))),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(
        apply(&mut state, 2, call("echo", &[], &["hi"])),
        failed(1, b"ERR the procedure ran out of fuel"),
        "a call that runs within the default runs out within a hundred"
    );
    let _fed = state
        .apply(
            Version::new(3),
            Command::Install(Install::Fuel(Fuel::DEFAULT)),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(
        apply(&mut state, 4, call("echo", &[], &["hi"])),
        called(3, b"hi")
    );
}

#[test]
fn a_procedure_holds_no_more_memory_than_it_may() {
    // It asks for 64 MiB more than it begins with.
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call("grow", &[], &[])),
        called(0, &[0]),
        "within the default"
    );
    let _less = state
        .apply(
            Version::new(2),
            Command::Install(Install::Heap(Heap::new(64).unwrap())),
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = apply(&mut state, 3, call("grow", &[], &[])) else {
        panic!("a call that trapped still replies");
    };
    assert!(
        matches!(&reply, Interpreted::Failed(said) if said.starts_with(b"ERR the procedure trapped")),
        "{reply:?}"
    );
}

#[test]
fn what_is_no_component_or_names_no_procedure_fails() {
    let not_component = Call::procedure(
        Digest::component(b"nothing"),
        b"echo".to_vec(),
        Vec::new(),
        Vec::new(),
    )
    .with_body(b"nothing".to_vec());
    assert_eq!(
        apply(&mut KvState::default(), 1, not_component),
        failed(
            0,
            b"ERR the body is not a component of oleaph:db procedures"
        )
    );
    assert_eq!(run("missing", &[], &[]), failed(0, b"no such procedure"));
    let unnamed = Call::procedure(Digest::component(GUEST), vec![0xFF], Vec::new(), Vec::new())
        .with_body(GUEST.to_vec());
    assert_eq!(
        apply(&mut KvState::default(), 1, unnamed),
        failed(0, b"ERR the procedure's name is not UTF-8")
    );
}

#[test]
fn limits_say_what_they_were_given() {
    let limits = Limits::new(8, NonZeroU32::new(9).unwrap());
    assert_eq!((limits.memory(), limits.instances().get()), (8, 9));
    let default = Limits::default();
    assert!(
        default.memory() >= 2 << 30 && default.instances().get() >= 64,
        "at least 2 GiB, and 64 at once: {default:?}"
    );
}

#[test]
fn a_wasm_interpreter_registers_no_lua_library() {
    let wasm = Wasm::new(Limits::default()).unwrap();
    assert!(oleaph_storage::Interpret::register(&wasm, b"lib").is_err());
    assert!(format!("{wasm:?}").starts_with("Wasm"), "debug");
}

#[test]
fn a_wasm_interpreter_keeps_what_it_compiles_where_it_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let wasm = Wasm::new(Limits::default()).unwrap();
    wasm.keep_compiled_in(dir.path());
    let sizes = oleaph_storage::Sizes::DEFAULT;
    assert_eq!(
        oleaph_storage::Interpret::admit(&wasm, GUEST, &sizes),
        Ok(())
    );
    let mut kept: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept.len(), 2, "the guest, parted and compiled: {kept:?}");
    assert!(
        kept[0].starts_with(&Digest::component(&counted(GUEST).unwrap()).hex())
            && kept[0].contains("-parted-"),
        "the component: {kept:?}"
    );
    assert!(kept[1].starts_with("oleaph-code-h"), "its code: {kept:?}");
}

#[test]
fn a_shard_runs_a_component_it_kept_without_its_body() {
    let mut state = KvState::default();
    let bare = || {
        Call::procedure(
            Digest::component(GUEST),
            b"echo".to_vec(),
            Vec::new(),
            vec![b"a".to_vec()],
        )
    };
    assert_eq!(
        apply(&mut state, 1, bare()),
        Outcome::Aborted(oleaph_storage::Abort::Unscripted),
        "not kept yet"
    );
    assert_eq!(
        apply(&mut state, 2, call("echo", &[], &["b"])),
        called(0, b"b")
    );
    assert_eq!(apply(&mut state, 3, bare()), called(0, b"a"), "kept");
}

#[test]
fn a_procedure_of_no_app_reads_what_changed_as_its_code_does_and_writes_the_first_format() {
    let kept = oleaph_data::Map::<String, u64>::named("waits");
    let waits = kept.clone().settled(2);
    let mut state = KvState::default();
    let before = oleaph_storage::WriteBatch::new().put(kept.key(&"ann".to_owned()), b"3".to_vec());
    let written = state
        .apply(Version::new(1), Command::Kv(before))
        .unwrap_or_else(|never| match never {});
    assert_eq!(written, Outcome::Committed(Version::new(1)));
    let call = |name: &str| {
        Call::procedure(
            Digest::component(GUEST),
            name.as_bytes().to_vec(),
            vec![waits.prefix().to_vec()],
            vec![b"ann".to_vec()],
        )
        .with_body(GUEST.to_vec())
    };
    assert_eq!(
        apply(&mut state, 2, call("wait-twice")),
        called(2, b"3000 6000"),
        "seconds, read as milliseconds"
    );
    assert_eq!(
        apply(&mut state, 3, call("wait-twice")),
        called(3, b"6000 12000")
    );
    assert_eq!(
        apply(&mut state, 4, call("wait-more")),
        called(3, b"refused: not an integer"),
        "as of the last write"
    );
    let held = state
        .get(&waits.key(&"ann".to_owned()))
        .unwrap_or_else(|never| match never {})
        .map(Cow::into_owned);
    assert_eq!(held.as_deref(), Some(b"12".as_slice()), "in seconds again");
}

//= docs/app-data.md#what-an-app-keeps
//# all lay it out in the same bytes
#[test]
fn a_procedure_reads_and_writes_a_typed_map_as_a_client_lays_it_out() {
    let stamina: oleaph_data::Map<String, i64> = oleaph_data::Map::named("stamina");
    let alice = "alice".to_owned();
    let mut state = KvState::default();
    let written = state
        .apply(
            Version::new(1),
            Command::Kv(oleaph_storage::WriteBatch::new().put(stamina.key(&alice), b"25".to_vec())),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(written, Outcome::Committed(Version::new(1)));
    let spend = |cost: &str| {
        Call::procedure(
            Digest::component(GUEST),
            b"stamina".to_vec(),
            vec![stamina.prefix().to_vec()],
            vec![b"alice".to_vec(), cost.as_bytes().to_vec()],
        )
        .with_body(GUEST.to_vec())
    };
    assert_eq!(apply(&mut state, 2, spend("10")), called(2, b"15"));
    assert_eq!(
        apply(&mut state, 3, spend("20")),
        failed(2, b"not enough stamina"),
        "fails, and writes nothing"
    );
    let held = state
        .get(&stamina.key(&alice))
        .unwrap_or_else(|never| match never {})
        .map(Cow::into_owned);
    assert_eq!(held, Some(b"15".to_vec()), "what a client reads");
    let elsewhere = Call::procedure(
        Digest::component(GUEST),
        b"stamina".to_vec(),
        vec![b"other".to_vec()],
        vec![b"alice".to_vec(), b"1".to_vec()],
    );
    assert_eq!(
        apply(&mut state, 4, elsewhere),
        failed(2, b"refused: the call declares no prefix of the key"),
        "a map it does not declare"
    );
}

#[test]
fn an_app_calls_out_and_takes_the_answer_once() {
    use oleaph_storage::{
        Abort, AppName, Install, Method, OutcallId, Outcalled, Response, Unanswered,
    };
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let command = |shard: &mut KvState, version: u64, command: Command| {
        interpreting();
        let outcome = shard.apply(Version::new(version), command);
        unmetered(outcome.unwrap_or_else(|never| match never {}))
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(&mut state, 1, Command::Install(install));
    let fetch = |shard: &mut KvState, version: u64| {
        let call = Call::app(
            shop.clone(),
            b"fetch".to_vec(),
            vec![b"p".to_vec()],
            vec![b"https://example.com/price".to_vec()],
        );
        command(shard, version, Command::Call(call))
    };
    assert_eq!(fetch(&mut state, 2), called(2, b"asked"));
    let sent: Vec<_> = state.outbox().collect();
    let [(id, sent)] = sent.as_slice() else {
        panic!("one outcall: {sent:?}");
    };
    assert_eq!(*id, OutcallId::new(Version::new(2), 0));
    let Some(Recipient::Web(outcall)) = sent.outcall().sending(Deadline::ZERO) else {
        panic!("a request to the web: {sent:?}");
    };
    assert_eq!(
        (outcall.method(), outcall.url(), outcall.limit()),
        (Method::Get, "https://example.com/price", 1024)
    );
    assert_eq!(
        outcall.headers(),
        [("accept".into(), b"text/plain".to_vec())]
    );
    let answer = Outcalled::new(*id, Ok(Response::new(200, Vec::new(), b"42".to_vec())));
    assert_eq!(
        command(&mut state, 3, Command::Outcalled(answer.clone())),
        called(3, b"ctx 200 42"),
        "the handler takes the answer"
    );
    assert_eq!(state.outbox().count(), 0, "awaited no more");
    assert_eq!(
        state.get(b"app/shop/p").unwrap().as_deref(),
        Some(&b"ctx 200 42"[..]),
        "in the app's area"
    );
    assert_eq!(
        command(&mut state, 4, Command::Outcalled(answer)),
        Outcome::Aborted(Abort::Unawaited),
        "an answer sent again changes nothing"
    );
    assert_eq!(fetch(&mut state, 5), called(5, b"asked"));
    let timed_out = Outcalled::new(
        OutcallId::new(Version::new(5), 0),
        Err(Unanswered::TimedOut),
    );
    assert_eq!(
        command(&mut state, 6, Command::Outcalled(timed_out)),
        called(6, b"ctx TimedOut")
    );
    let by_digest = Call::procedure(
        Digest::component(GUEST),
        b"fetch".to_vec(),
        vec![b"p".to_vec()],
        vec![b"https://example.com".to_vec()],
    )
    .with_body(GUEST.to_vec());
    assert_eq!(
        command(&mut state, 7, Command::Call(by_digest)),
        Outcome::Aborted(Abort::Unanswerable),
        "only an app takes answers"
    );
    let query = Call::app(
        shop,
        b"fetch".to_vec(),
        vec![b"p".to_vec()],
        vec![b"https://example.com".to_vec()],
    )
    .with_access(Access::Read);
    assert_eq!(
        command(&mut state, 8, Command::Call(query)),
        called(6, b"refused: read-only"),
        "a query may not call out"
    );
    assert_eq!(state.outbox().count(), 0);
}

/// What a call of the guest's `publish` comes to
/// on a shard that installed it as `shop`, and what it told to publish.
fn publishing(call: Call) -> (Outcome, Vec<(String, String, Said)>) {
    interpreting();
    let mut state = KvState::default();
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: GUEST.to_vec(),
    };
    let mut told = Vec::new();
    let _installed = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    let outcome = state
        .apply_noting(
            Version::new(2),
            Deadline::ZERO,
            Command::Call(call),
            |noted| {
                if let Noted::Published(app, published) = noted {
                    told.push((
                        app.as_str().to_owned(),
                        published.channel().to_owned(),
                        published.said().clone(),
                    ));
                }
            },
        )
        .unwrap_or_else(|never| match never {});
    (unmetered(outcome), told)
}

#[test]
fn an_app_publishes_once_its_call_applies() {
    use oleaph_storage::Abort;
    let call = |args: &[&[u8]]| {
        Call::app(
            "shop".parse().unwrap(),
            b"publish".to_vec(),
            vec![b"p".to_vec()],
            args.iter().map(|arg| arg.to_vec()).collect(),
        )
    };
    let on_room = |said| ("shop".to_owned(), "room".to_owned(), said);
    assert_eq!(
        publishing(call(&[b"room", b"hi"])),
        (
            called(2, b"published"),
            vec![
                on_room(Said::Text("hi".into())),
                on_room(Said::Bytes(b"hi".as_slice().into())),
            ]
        ),
        "in order"
    );
    assert_eq!(
        publishing(call(&[b"room", b"hi", b"fail"])),
        (failed(1, b"published in vain"), Vec::new()),
        "a call that fails publishes nothing"
    );
    assert_eq!(
        publishing(call(&[b"room", b"hi"]).with_access(Access::Read)),
        (called(1, b"refused: read-only"), Vec::new()),
        "a query may not publish"
    );
    let by_digest = Call::procedure(
        Digest::component(GUEST),
        b"publish".to_vec(),
        vec![b"p".to_vec()],
        vec![b"room".to_vec(), b"hi".to_vec()],
    )
    .with_body(GUEST.to_vec());
    assert_eq!(
        publishing(by_digest),
        (Outcome::Aborted(Abort::Unanswerable), Vec::new()),
        "only an app has channels"
    );
}

#[test]
fn a_component_says_its_procedures_cards() {
    interpreting();
    let body = Body::new(Digest::component(GUEST), GUEST, Allowance::DEFAULT);
    let cards = catalog(Language::Wasm, body).unwrap();
    let summary: Vec<_> = cards
        .iter()
        .map(|card| {
            let parameters: Vec<_> = card
                .parameters()
                .iter()
                .map(|parameter| (parameter.name(), parameter.kind(), parameter.need()))
                .collect();
            (card.name(), card.access(), parameters, card.results())
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                "left",
                Access::Read,
                vec![("player", Kind::Text, Need::Required)],
                ["stamina".to_owned()].as_slice()
            ),
            (
                "stamina",
                Access::Write,
                vec![
                    ("player", Kind::Text, Need::Required),
                    ("cost", Kind::Integer, Need::Optional),
                    ("note", Kind::Text, Need::Optional),
                ],
                ["stamina".to_owned()].as_slice()
            ),
        ]
    );
    let left = cards.first().unwrap();
    assert_eq!(left.description(), "How much stamina a player has left.");
    assert_eq!(
        left.parameters().first().map(Parameter::description),
        Some("the player's name")
    );
    let stamina: oleaph_data::Map<String, i64> = oleaph_data::Map::named("stamina");
    assert_eq!(
        left.prefixes(),
        [stamina.prefix().to_vec()],
        "the typed map's prefix"
    );
}

#[test]
fn a_component_says_how_often_each_may_ask_it() {
    interpreting();
    let of = |bytes: &'static [u8]| {
        let body = Body::new(Digest::component(bytes), bytes, Allowance::DEFAULT);
        limits(Language::Wasm, body)
    };
    let said = Rules::read("1 60000 address /hammered");
    assert_eq!(of(GUEST), Ok(said));
    // It is asked once, and what it said is kept.
    let kept = [of(GUEST), of(GUEST)].map(|read| match read {
        Ok(Rules::Said(rules)) => rules,
        other => panic!("no rules: {other:?}"),
    });
    assert!(Arc::ptr_eq(&kept[0], &kept[1]));
    assert_eq!(
        of(b"none"),
        Err(Uncatalogued::Unread(
            "ERR the body is not a component of oleaph:db procedures".into()
        ))
    );
}

#[test]
fn what_is_no_component_or_stalls_says_no_cards() {
    interpreting();
    let nothing = Body::new(
        Digest::component(b"nothing"),
        b"nothing",
        Allowance::DEFAULT,
    );
    assert_eq!(
        catalog(Language::Wasm, nothing),
        Err(Uncatalogued::Unread(
            "ERR the body is not a component of oleaph:db procedures".to_owned()
        ))
    );
    let starved = Body::new(
        Digest::component(GUEST),
        GUEST,
        Allowance::DEFAULT.burning(Fuel::new(10)),
    );
    assert_eq!(
        catalog(Language::Wasm, starved),
        Err(Uncatalogued::Unread(
            "ERR the component could not say its procedures' cards".to_owned()
        ))
    );
}

#[test]
fn an_app_asks_a_daemon_of_its_space_and_takes_the_answer() {
    use oleaph_storage::{
        AppName, Install, LARGEST_MAIL, MAIL_LIFE, Method, Outcalled, Response, Sent,
    };
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let command = |shard: &mut KvState, version: u64, command: Command| {
        interpreting();
        let outcome = shard.apply(Version::new(version), command);
        unmetered(outcome.unwrap_or_else(|never| match never {}))
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(&mut state, 1, Command::Install(install));
    let mail = |daemon: &str, body: Vec<u8>| {
        let args = vec![daemon.into(), b"/digest?day=1".to_vec(), body];
        Call::app(shop.clone(), b"mail".to_vec(), vec![b"p".to_vec()], args)
    };
    let query = mail("bot", Vec::new()).with_access(Access::Read);
    let args = ["other", "/", "", "1500"].map(|arg| arg.as_bytes().to_vec());
    let brief = Call::app(
        shop.clone(),
        b"mail".to_vec(),
        vec![b"p".to_vec()],
        args.to_vec(),
    );
    let taken = "/digest?day=1".len() + "x-by".len() + "app".len();
    let most = LARGEST_MAIL.saturating_sub(taken);
    for (version, call, said) in [
        (2, query, &b"refused: read-only"[..]),
        (3, mail("no such name", Vec::new()), b"refused: misnamed"),
        (
            4,
            mail("bot", vec![0; most.saturating_add(1)]),
            b"refused: too large",
        ),
        (5, mail("bot", vec![0; most]), b"asked"),
        (6, mail("bot", b"text".to_vec()), b"asked"),
        (7, brief, b"asked"),
    ] {
        let outcome = command(&mut state, version, Command::Call(call));
        let Outcome::Called { reply, .. } = outcome else {
            panic!("not called: {outcome:?}");
        };
        let (Interpreted::Replied(told) | Interpreted::Failed(told)) = reply else {
            panic!("no reply: {reply:?}");
        };
        assert_eq!(told, said, "{version}");
    }
    let sent: Vec<_> = state
        .outbox()
        .map(|(id, sent)| (id, sent.clone()))
        .collect();
    let [_, (id, sent), (_, sooner)] = sent.as_slice() else {
        panic!("three mails: {sent:?}");
    };
    let until = |kept: &Sent| kept.outcall().mail().unwrap().posted().unwrap().until();
    let least = MAIL_LIFE.saturating_sub(Duration::from_millis(1_500));
    assert_eq!(
        until(sent),
        until(sooner).after(least),
        "one waits less long"
    );
    let kept = sent.outcall().mail().expect("a mail");
    assert_eq!(kept.daemon().to_string(), "bot");
    assert_eq!(kept.posted().map(|posted| posted.id().number()), Some(2));
    let request = kept.request();
    assert_eq!(
        (request.method(), request.url()),
        (Method::Post, "/digest?day=1")
    );
    assert_eq!(request.headers(), [("x-by".into(), b"app".to_vec())]);
    assert_eq!(request.body(), b"text");
    let answer = Outcalled::new(*id, Ok(Response::new(201, Vec::new(), b"done".to_vec())));
    assert_eq!(
        command(&mut state, 8, Command::Outcalled(answer)),
        called(8, b"ctx 201 done"),
        "the handler takes the answer"
    );
    assert_eq!(state.outbox().count(), 2, "the others wait on");
}

#[test]
fn an_app_sends_a_message_another_takes_once_and_the_reply_comes_back() {
    use oleaph_storage::{AppName, Install, OutcallId, Outcalled};
    let (shop, cart): (AppName, AppName) = ("shop".parse().unwrap(), "cart".parse().unwrap());
    let mut state = KvState::default();
    let command = |shard: &mut KvState, version: u64, command: Command| {
        interpreting();
        let outcome = shard.apply(Version::new(version), command);
        unmetered(outcome.unwrap_or_else(|never| match never {}))
    };
    for (version, app) in [(1, &shop), (2, &cart)] {
        let install = Install::App {
            app: app.clone(),
            body: GUEST.to_vec(),
        };
        let _installed = command(&mut state, version, Command::Install(install));
    }
    let tell = Call::app(
        shop.clone(),
        b"tell".to_vec(),
        vec![b"p".to_vec()],
        vec![b"cart".to_vec(), b"echo".to_vec(), b"hi".to_vec()],
    );
    assert_eq!(
        command(&mut state, 3, Command::Call(tell)),
        called(3, b"sent")
    );
    let sent: Vec<_> = state
        .outbox()
        .map(|(id, sent)| (id, sent.clone()))
        .collect();
    let [(id, sent)] = sent.as_slice() else {
        panic!("one message: {sent:?}");
    };
    assert_eq!(*id, OutcallId::new(Version::new(3), 0));
    let delivered = Call::delivered(sent).expect("stamped as it was kept");
    assert_eq!(delivered.app_name(), Some(&cart));
    assert_eq!(
        command(&mut state, 4, Command::Call(delivered.clone())),
        called(3, b"hi"),
        "the procedure of the other app runs"
    );
    assert_eq!(
        command(&mut state, 5, Command::Call(delivered)),
        called(3, b"hi"),
        "delivered twice, it ran once"
    );
    let reply = Outcalled::replied(*id, Ok(Interpreted::Replied(b"hi".to_vec())));
    assert_eq!(
        command(&mut state, 6, Command::Outcalled(reply)),
        called(6, b"ctx ok hi"),
        "the sender's handler takes the reply"
    );
    assert_eq!(
        state.get(b"app/shop/p").unwrap().as_deref(),
        Some(&b"ctx ok hi"[..])
    );
    let misnamed = Call::app(
        shop,
        b"tell".to_vec(),
        vec![b"p".to_vec()],
        vec![b"Not An App".to_vec(), b"echo".to_vec()],
    );
    assert_eq!(
        command(&mut state, 7, Command::Call(misnamed)),
        called(6, b"refused: misnamed")
    );
}

#[test]
fn an_app_sets_a_timer_that_fires_once_its_moment_comes() {
    use oleaph_storage::{Abort, AppName, Install, OutcallId, Outcalled};
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let command = |shard: &mut KvState, (version, now): (u64, u64), command: Command| {
        interpreting();
        let outcome = shard.apply_at(Version::new(version), Deadline::from_millis(now), command);
        unmetered(outcome.unwrap_or_else(|never| match never {}))
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(&mut state, (1, 0), Command::Install(install));
    let ring = |at: &str| {
        Call::app(
            shop.clone(),
            b"ring".to_vec(),
            vec![b"p".to_vec()],
            vec![at.as_bytes().to_vec()],
        )
    };
    assert_eq!(
        command(&mut state, (2, 10), Command::Call(ring("100"))),
        at_moment(10, called(2, b"set"))
    );
    let id = OutcallId::new(Version::new(2), 0);
    let due: Vec<_> = state
        .outbox()
        .map(|(each, sent)| (each, sent.outcall().sending(Deadline::from_millis(100))))
        .collect();
    assert_eq!(
        due,
        [(id, Some(Recipient::Later(Deadline::from_millis(100))))]
    );
    assert_eq!(
        command(
            &mut state,
            (3, 99),
            Command::Outcalled(Outcalled::fired(id))
        ),
        Outcome::Aborted(Abort::Early),
        "not yet"
    );
    assert_eq!(state.outbox().count(), 1, "the timer stays");
    assert_eq!(
        command(
            &mut state,
            (4, 100),
            Command::Outcalled(Outcalled::fired(id))
        ),
        at_moment(100, called(4, b"ctx rang")),
        "its handler runs once the shard's clock reaches it"
    );
    assert_eq!(
        state.get(b"app/shop/p").unwrap().as_deref(),
        Some(&b"ctx rang"[..])
    );
    assert_eq!(
        command(
            &mut state,
            (5, 200),
            Command::Outcalled(Outcalled::fired(id))
        ),
        Outcome::Aborted(Abort::Unawaited),
        "once"
    );
    let query = ring("100").with_access(Access::Read);
    assert_eq!(
        command(&mut state, (6, 200), Command::Call(query)),
        at_moment(200, called(5, b"refused: read-only"))
    );
}

#[test]
fn an_apps_calls_count_the_fuel_they_burn() {
    use oleaph_storage::{AppName, Install};
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let command = |shard: &mut KvState, version: u64, command: Command| {
        interpreting();
        shard
            .apply(Version::new(version), command)
            .unwrap_or_else(|never| match never {})
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(&mut state, 1, Command::Install(install));
    let whole = |shard: &KvState| {
        shard
            .usage()
            .find(|(app, _)| **app == shop)
            .map_or(0, |(_, spent)| spent.fuel())
    };
    let setup = whole(&state);
    assert!(setup > 0, "its setup ran");
    let burned = |shard: &KvState| whole(shard).saturating_sub(setup);
    let echo = Call::app(
        shop.clone(),
        b"echo".to_vec(),
        Vec::new(),
        vec![b"hi".to_vec()],
    );
    let echoed = command(&mut state, 2, Command::Call(echo.clone()));
    let once = burned(&state);
    assert!(
        matches!(echoed, Outcome::Called { burned: told, .. } if told == once),
        "it says so: {echoed:?}"
    );
    assert_eq!(unmetered(echoed), called(1, b"hi"));
    assert!(
        once > 1_000,
        "an echo runs a thousand instructions and more: {once}"
    );
    assert!(once < 1_000_000, "an echo burns little: {once}");
    let _again = command(&mut state, 3, Command::Call(echo));
    assert_eq!(
        Some(burned(&state)),
        once.checked_mul(2),
        "the same call burns the same"
    );
    let failing = Call::app(
        shop.clone(),
        b"write-then-fail".to_vec(),
        vec![b"k".to_vec()],
        Vec::new(),
    );
    let _failed = command(&mut state, 4, Command::Call(failing));
    assert!(
        Some(burned(&state)) > once.checked_mul(2),
        "a call that fails burns too"
    );
    let stored = state
        .usage()
        .find(|(app, _)| **app == shop)
        .map(|(_, spent)| spent.stored());
    assert_eq!(stored, Some(0), "it wrote nothing");
}

//= docs/apps.md#limits
//# what one app stores, and burns a day
#[test]
fn a_curbed_app_runs_only_what_its_curb_lets_it() {
    use oleaph_storage::{Abort, AppName, Curb, Install};
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let mut at = 0_u64;
    let mut command = |command: Command| {
        interpreting();
        at = at.saturating_add(1);
        let outcome = state.apply(Version::new(at), command);
        unmetered(outcome.unwrap_or_else(|never| match never {}))
    };
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = command(Command::Install(install));
    let curbing = |curb| {
        Command::Install(Install::Curb {
            app: shop.clone(),
            curb,
        })
    };
    let set = |value: &[u8]| {
        Command::Call(Call::app(
            shop.clone(),
            b"set-get".to_vec(),
            vec![b"k".to_vec()],
            vec![value.to_vec()],
        ))
    };
    let echo = || {
        Command::Call(Call::app(
            shop.clone(),
            b"echo".to_vec(),
            Vec::new(),
            vec![b"hi".to_vec()],
        ))
    };
    assert_eq!(command(set(b"v")), called(2, b"v"), "free");
    let _full = command(curbing(Curb::Full));
    assert_eq!(command(set(b"w")), Outcome::Aborted(Abort::Full));
    assert_eq!(
        command(echo()),
        called(3, b"hi"),
        "but runs what writes nothing"
    );
    let _exhausted = command(curbing(Curb::Exhausted));
    assert_eq!(command(echo()), Outcome::Aborted(Abort::Exhausted));
    let _freed = command(curbing(Curb::Free));
    assert_eq!(command(set(b"x")), called(9, b"x"), "freed");
}

mod objects;
mod rewriting;
mod setup;
mod web;
mod words;

#[test]
fn only_a_component_within_its_spaces_sizes_is_admitted() {
    interpreting();
    let sizes = oleaph_storage::Sizes::DEFAULT;
    assert_eq!(oleaph_storage::admit(Language::Wasm, GUEST, &sizes), Ok(()));
    assert!(
        matches!(
            oleaph_storage::admit(Language::Wasm, b"\0asm\x01\0\0\0", &sizes),
            Err(oleaph_storage::Unadmitted::Unfit(_))
        ),
        "a core module is no component"
    );
    let small: oleaph_storage::Sizes = "body 1000 code 100 functions 3 globals 2".parse().unwrap();
    assert!(
        matches!(
            oleaph_storage::admit(Language::Wasm, GUEST, &small),
            Err(oleaph_storage::Unadmitted::Exceeds(_))
        ),
        "the guest is larger than a kilobyte"
    );
}

/// Replicas of one shard run an app alike only on one release of the engine, so
/// it is one that is mended for two years: every twelfth.
#[test]
fn apps_run_on_an_engine_that_is_mended_for_long() {
    let locked = include_str!("../../../../Cargo.lock");
    let (_, engine) = locked
        .split_once("name = \"wasmtime\"\nversion = \"")
        .unwrap();
    let (major, _) = engine.split_once('.').unwrap();
    let major: u32 = major.parse().unwrap();
    assert_eq!(major % 12, 0, "{major}");
}
