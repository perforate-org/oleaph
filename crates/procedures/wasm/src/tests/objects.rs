//! A procedure reaches the catalog of objects as its space grants,
//! and a bucket its app makes is its own.

use oleaph_crypto::Principal;
use oleaph_objects::{Secret, VoucherId};
use oleaph_storage::{
    Abort, Access, AppName, Call, Caller, Command, Grants, Install, KvState, Outcome, Version,
};

use super::{GUEST, apply, call, called, interpreting};

/// The prefixes a call of the catalog's `attached` bucket declares: the
/// bucket's record and its objects.
fn attached() -> Vec<Vec<u8>> {
    vec![
        b"objects/_/attached".to_vec(),
        b"objects/attached/".to_vec(),
    ]
}

/// The call of `app`'s procedure `name` on the `attached` bucket, given
/// `args`.
fn of(app: &AppName, name: &str, args: &[&[u8]]) -> Call {
    let args = args.iter().map(|arg| arg.to_vec()).collect();
    Call::app(app.clone(), name.as_bytes().to_vec(), Vec::new(), args).with_shared(attached())
}

/// `app` installed from the guest at `at`, granted `grants` at `at + 1`.
fn install(state: &mut KvState, at: u64, app: &AppName, grants: &str) {
    interpreting();
    let mut command = |version: u64, command: Command| {
        let _done = state
            .apply(Version::new(version), command)
            .unwrap_or_else(|never| match never {});
    };
    let body = GUEST.to_vec();
    command(
        at,
        Command::Install(Install::App {
            app: app.clone(),
            body,
        }),
    );
    let grants = grants.parse::<Grants>().unwrap();
    let app = app.clone();
    command(
        at.saturating_add(1),
        Command::Install(Install::Grants { app, grants }),
    );
}

//= docs/storage.md#oleaph-storage
//# an app can change it in the same transaction as the rest of its data
#[test]
fn an_app_puts_reads_lists_and_deletes_the_objects_of_its_bucket() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "write:objects/");
    assert_eq!(
        apply(&mut state, 3, of(&notes, "bucket", &[b"attached"])),
        called(3, b"")
    );
    let attach = |key: &[u8], body: &[u8]| of(&notes, "attach", &[b"attached", key, body]);
    assert_eq!(
        apply(&mut state, 4, attach(b"a.txt", b"hello")),
        called(4, b"\"5d41402abc4b2a76b9719d911017c592\""),
        "the MD5 of the body"
    );
    assert_eq!(
        apply(&mut state, 5, attach(b"a.txt", b"again")),
        called(4, b"fault: Exists"),
        "put only where no object is"
    );
    let _b = apply(&mut state, 6, attach(b"b.txt", b"bee"));
    let read = of(&notes, "attached", &[b"attached", b"a.txt"]).with_access(Access::Read);
    assert_eq!(
        apply(&mut state, 7, read),
        called(6, b"hello text/plain 5 by=guest")
    );
    let listed = of(&notes, "attachments", &[b"attached", b""]);
    assert_eq!(apply(&mut state, 8, listed), called(6, b"a.txt,b.txt"));
    let after = of(&notes, "attachments", &[b"attached", b"a.txt"]);
    assert_eq!(apply(&mut state, 9, after), called(6, b"b.txt"));
    let detach = of(&notes, "detach", &[b"attached", b"a.txt"]);
    assert_eq!(apply(&mut state, 10, detach), called(10, b""));
    let gone = of(&notes, "attached", &[b"attached", b"a.txt"]);
    assert_eq!(apply(&mut state, 11, gone), called(10, b"fault: NoSuchKey"));
    assert!(
        state.get(b"objects/attached/k/b.txt").unwrap().is_some(),
        "the catalog lies among the space's keys"
    );
}

#[test]
fn a_bucket_an_app_made_is_closed_to_other_apps() {
    let mut state = KvState::default();
    let (notes, other): (AppName, AppName) = ("notes".parse().unwrap(), "other".parse().unwrap());
    install(&mut state, 1, &notes, "write:objects/");
    install(&mut state, 3, &other, "write:objects/");
    assert_eq!(
        apply(&mut state, 5, of(&notes, "bucket", &[b"attached"])),
        called(5, b"")
    );
    assert_eq!(
        apply(&mut state, 6, of(&other, "bucket", &[b"attached"])),
        called(5, b"fault: BucketExists")
    );
    let attach = of(&other, "attach", &[b"attached", b"a.txt", b"mine"]);
    assert_eq!(apply(&mut state, 7, attach), called(5, b"fault: Owned"));
    let read = of(&other, "attached", &[b"attached", b"a.txt"]);
    assert_eq!(apply(&mut state, 8, read), called(5, b"fault: Owned"));
    assert_eq!(state.get(b"objects/attached/k/a.txt").unwrap(), None);
}

#[test]
fn an_app_is_refused_what_its_call_does_not_declare_or_may_not_write() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "write:objects/");
    let query = of(&notes, "bucket", &[b"attached"]).with_access(Access::Read);
    assert_eq!(apply(&mut state, 3, query), called(2, b"fault: ReadOnly"));
    let undeclared = Call::app(
        notes.clone(),
        b"bucket".to_vec(),
        Vec::new(),
        vec![b"attached".to_vec()],
    );
    assert_eq!(
        apply(&mut state, 4, undeclared),
        called(2, b"fault: Undeclared")
    );
    assert_eq!(
        apply(&mut state, 5, of(&notes, "bucket", &[b"attached"])),
        called(5, b"")
    );
    let long = vec![b'x'; 16 * 1024 + 1];
    let attach = of(&notes, "attach", &[b"attached", b"long", &long]);
    assert_eq!(apply(&mut state, 6, attach), called(5, b"fault: TooLarge"));
    let misnamed = of(&notes, "attach", &[b"Attached", b"a", b"x"]);
    assert_eq!(
        apply(&mut state, 7, misnamed),
        called(5, b"fault: Misnamed")
    );
    let missing = of(&notes, "attach", &[b"attached", b"", b"x"]);
    assert_eq!(apply(&mut state, 8, missing), called(5, b"fault: Misnamed"));
    let by_digest = call("bucket", &[""], &["attached"]);
    assert_eq!(
        apply(&mut state, 9, by_digest),
        called(5, b"fault: Undeclared"),
        "a call by digest reaches no key outside an area"
    );
    let most = vec![b'x'; 16 * 1024];
    let fits = of(&notes, "attach", &[b"attached", b"most", &most]);
    let _fitted = apply(&mut state, 10, fits);
    assert!(
        state.get(b"objects/attached/k/most").unwrap().is_some(),
        "a body of 16 KiB lies in the catalog"
    );
}

#[test]
fn an_app_not_granted_the_catalog_reaches_none_of_it() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "read:objects/");
    assert_eq!(
        apply(&mut state, 3, of(&notes, "bucket", &[b"attached"])),
        Outcome::Aborted(Abort::Ungranted),
        "read, but not written"
    );
}

#[test]
fn the_objects_of_an_apps_bucket_count_against_what_it_stores() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "write:objects/");
    let stored = |held: &KvState| {
        held.usage()
            .find(|(app, _)| app.as_str() == "notes")
            .map_or(0, |(_, spent)| spent.stored())
    };
    let _made = apply(&mut state, 3, of(&notes, "bucket", &[b"attached"]));
    assert_eq!(stored(&state), 0, "a bucket holds nothing");
    let attach = of(&notes, "attach", &[b"attached", b"a.txt", b"hello"]);
    let _put = apply(&mut state, 4, attach);
    assert_eq!(stored(&state), 5, "the body's bytes");
    let _deleted = apply(
        &mut state,
        5,
        of(&notes, "detach", &[b"attached", b"a.txt"]),
    );
    assert_eq!(stored(&state), 0);
}

#[test]
fn an_app_vouches_for_its_objects_by_the_id_of_a_secret_it_never_sees() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "write:objects/");
    let _made = apply(&mut state, 3, of(&notes, "bucket", &[b"attached"]));
    let secret = Secret::from_bytes(&[7; 16]).unwrap();
    let id = secret.id();
    let key = format!("objects/attached/g/{id}");
    let held = |kept: &KvState| kept.get(key.as_bytes()).unwrap().is_some();
    let signer = Principal::from_bytes(b"signer").unwrap();
    let vouch =
        of(&notes, "vouch", &[b"attached", id.as_bytes(), b"a/"]).by(Caller::Principal(signer));
    assert_eq!(apply(&mut state, 4, vouch), called(4, b""));
    assert!(held(&state), "recorded by its id");
    let short = of(&notes, "vouch", &[b"attached", &[7; 31], b""]);
    assert_eq!(
        apply(&mut state, 5, short),
        called(4, b"fault: Unvouchable")
    );
    let revoke = of(&notes, "revoke", &[b"attached", id.as_bytes()]);
    assert_eq!(apply(&mut state, 6, revoke), called(6, b""));
    assert!(!held(&state), "revoked");
}

#[test]
fn an_app_opens_an_object_to_anyone_and_closes_it() {
    let mut state = KvState::default();
    let notes: AppName = "notes".parse().unwrap();
    install(&mut state, 1, &notes, "write:objects/");
    let _made = apply(&mut state, 3, of(&notes, "bucket", &[b"attached"]));
    let id = VoucherId::opening(&"a.png".parse().unwrap());
    let key = format!("objects/attached/g/{id}");
    let held = |kept: &KvState| kept.get(key.as_bytes()).unwrap().is_some();
    let open = of(&notes, "open", &[b"attached", b"a.png"]);
    assert_eq!(apply(&mut state, 4, open), called(4, b""));
    assert!(held(&state), "recorded by the key's id");
    let misnamed = of(&notes, "open", &[b"attached", b""]);
    assert_eq!(
        apply(&mut state, 5, misnamed),
        called(4, b"fault: Misnamed")
    );
    let close = of(&notes, "close", &[b"attached", b"a.png"]);
    assert_eq!(apply(&mut state, 6, close), called(6, b""));
    assert!(!held(&state), "closed");
}
