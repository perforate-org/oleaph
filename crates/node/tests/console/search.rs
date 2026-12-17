//! Namespaces the operator declares searchable, searched from the console.

use super::{Console, ask_until};

#[test]
fn a_searchable_namespace_finds_what_it_holds_and_forgets_what_it_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_until(&mut console, "namespace notes cft", 1, "ok"));
    drop(ask_until(
        &mut console,
        "put tea {\"title\":\"緑茶の淹れ方\"} in notes",
        1,
        "ok",
    ));
    drop(ask_until(
        &mut console,
        "put cake {\"title\":\"cheesecake\"} in notes",
        1,
        "ok",
    ));
    assert_eq!(
        console.ask("search notes 緑茶", 1),
        "no passage of notes matches",
        "nothing is indexed before the operator asks"
    );
    drop(ask_until(&mut console, "searchable notes text", 1, "ok"));
    // The shard learns it once the install chore next looks, and the
    // indexer reads it all on its next round.
    let found = ask_until(&mut console, "search notes 緑茶", 1, "tea #0");
    assert_eq!(found, "tea #0 緑茶の淹れ方", "{found}");
    // Later changes reach the index as they apply.
    drop(ask_until(
        &mut console,
        "put scone {\"title\":\"抹茶のスコーン\"} in notes",
        1,
        "ok",
    ));
    drop(ask_until(
        &mut console,
        "search notes スコーン",
        1,
        "scone #0",
    ));
    drop(ask_until(&mut console, "del tea in notes", 1, "ok"));
    drop(ask_until(
        &mut console,
        "search notes 緑茶",
        1,
        "no passage of notes matches",
    ));
    assert_eq!(
        console.ask("search notes cheesecake", 1),
        "cake #0 cheesecake",
        "the rest stays"
    );
    assert_eq!(
        console.ask("search diary tea", 1),
        "error: there is no namespace diary",
        "no such namespace"
    );
    // Once it is no longer searchable, the node drops its index.
    drop(ask_until(&mut console, "searchable notes none", 1, "ok"));
    drop(ask_until(
        &mut console,
        "search notes cheesecake",
        1,
        "no passage of notes matches",
    ));
    assert!(console.quit().is_empty(), "nothing more");
}
