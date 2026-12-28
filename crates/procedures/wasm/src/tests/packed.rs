//! Keys and values handed over as one list, both ways.

use oleaph_codec::put_bytes;
use oleaph_storage::{
    Access, Call, Command, Grants, Install, Interpreted, KvState, Outcome, Version,
};

use super::{GUEST, apply, call, interpreting, replied};

/// `parts`, each after its length.
fn packed(parts: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        put_bytes(&mut out, part.as_bytes()).unwrap();
    }
    out
}

/// A call that puts `entries`, for 50 milliseconds if it says so, and then
/// gets `keys`.
fn handing(whose: &str, entries: &[&str], (many, keys): (&str, &[&str])) -> Call {
    let words = [
        whose.as_bytes().to_vec(),
        packed(entries),
        many.as_bytes().to_vec(),
        packed(keys),
    ];
    let app = "shop".parse().unwrap();
    Call::app(app, b"packed".to_vec(), Vec::new(), words.to_vec())
        .with_shared(vec![b"users/".to_vec()])
}

/// A state whose app `shop` may write under `users/`.
fn shop() -> KvState {
    interpreting();
    let mut state = KvState::default();
    let app = || "shop".parse().unwrap();
    let grants = "write:users/".parse::<Grants>().unwrap();
    let installed = [
        Install::App {
            app: app(),
            body: GUEST.to_vec(),
        },
        Install::Grants { app: app(), grants },
    ];
    for (version, install) in (1..).zip(installed) {
        let _installed = state
            .apply(Version::new(version), Command::Install(install))
            .unwrap_or_else(|never| match never {});
    }
    state
}

#[test]
fn an_app_puts_gets_and_lists_many_keys_at_once() {
    let mut state = shop();
    let many = handing(
        "own",
        &["a", "1", "b", "2", "c", "3"],
        ("50", &["b", "x", "a"]),
    );
    let got = [
        b"\x01".to_vec(),
        packed(&["2"]),
        b"\0\x01".to_vec(),
        packed(&["1"]),
    ]
    .concat();
    let last = packed(&["c", "3", "b", "2"]);
    assert_eq!(replied(&mut state, (3, 1_000), many), [got, last].concat());
    let lasting = handing("own", &["b", "4", "b", "5"], ("", &[]));
    let listed = replied(&mut state, (4, 1_049), lasting);
    assert_eq!(listed, packed(&["c", "3", "b", "5"]), "in order");
    let nothing = handing("own", &[], ("", &["a"]));
    let left = [b"\0".to_vec(), packed(&["b", "5"])].concat();
    assert_eq!(replied(&mut state, (5, 1_050), nothing), left, "gone");
}

#[test]
fn an_app_hands_over_keys_outside_its_area() {
    let mut state = shop();
    let entries = ["users/2", "bob", "users/1", "ann"];
    let many = handing("shared", &entries, ("50", &["users/2"]));
    let got = [b"\x01".to_vec(), packed(&["bob"])].concat();
    let listed = packed(&["users/1", "ann", "users/2", "bob"]);
    let first = replied(&mut state, (3, 1_000), many);
    assert_eq!(first, [got, listed].concat());
    let none = handing("shared", &[], ("", &["users/2"]));
    assert_eq!(replied(&mut state, (4, 1_050), none), b"\0");
}

#[test]
fn many_entries_are_put_all_or_none() {
    let mut state = shop();
    let mut said = |version, call| replied(&mut state, (version, 0), call);
    let stray = handing("shared", &["users/1", "ann", "else", "x"], ("", &[]));
    assert_eq!(said(3, stray), b"undeclared");
    let unread = handing("shared", &[], ("", &["else"]));
    assert_eq!(said(4, unread), b"undeclared");
    let query = handing("own", &["a", "1"], ("", &[])).with_access(Access::Read);
    assert_eq!(said(5, query), b"read-only");
    let without_area = call("packed", &[""], &["shared", "", "", ""]);
    assert_eq!(said(6, without_area), b"undeclared");
    let first = handing("shared", &[], ("", &["users/1"]));
    assert_eq!(said(7, first), b"\0", "what was refused wrote nothing");
}

#[test]
fn a_list_that_is_cut_short_stops_the_call() {
    let cut = call("packed", &[""], &["own", "\x01\0\0\0", "", ""]);
    let outcome = apply(&mut KvState::default(), 1, cut);
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not a call");
    };
    assert!(!matches!(reply, Interpreted::Replied(_)), "{reply:?}");
}
