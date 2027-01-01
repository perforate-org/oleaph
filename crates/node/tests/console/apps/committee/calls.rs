//! Calls over HTTP of apps that a committee keeps.

use super::super::{GUEST, WEB_GUEST, committee_of_one, http, http_signed, on_ledger, took};

/// The committee's members check the request themselves: neither the node
/// that took it in nor its key is who the app is told called.
#[test]
fn an_app_on_a_bft_space_is_told_who_signed_a_request() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    assert_eq!(
        on_ledger(ours, &["install", "shop", GUEST]),
        took("shop", GUEST)
    );
    assert_eq!(
        on_ledger(ours, &["install", "web", WEB_GUEST]),
        took("web", WEB_GUEST)
    );

    let unsigned = http(&addr, "GET", "/ledger/shop/caller", "");
    assert!(unsigned.ends_with("\r\n\r\nanonymous"), "{unsigned}");
    for (method, seed) in [("GET", 1), ("POST", 1), ("POST", 2)] {
        let (said, signer) = http_signed(&addr, (method, "/ledger/shop/caller"), seed);
        let told = [b"principal ".as_slice(), signer.as_bytes()].concat();
        let shown = String::from_utf8_lossy(&said).into_owned();
        assert!(said.ends_with(&told), "{method}: {shown}");
    }
    let handled = http(&addr, "GET", "/ledger/web/caller", "");
    assert!(handled.ends_with("\r\n\r\nAnonymous"), "{handled}");
    let (told, _) = http_signed(&addr, ("GET", "/ledger/web/caller"), 1);
    let told = String::from_utf8_lossy(&told).into_owned();
    assert!(told.contains("\r\n\r\nPrincipal("), "{told}");
    let (counted, _) = http_signed(&addr, ("POST", "/ledger/web/count"), 1);
    assert!(counted.ends_with(b"\r\n\r\n1"), "its handler writes");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Every shard is told, as of a grant, and the node that keeps the shard
/// answers from then on, still telling the app who signed.
#[test]
fn a_controller_has_one_node_answer_the_reads_of_an_app() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    assert_eq!(
        on_ledger(ours, &["install", "shop", GUEST]),
        took("shop", GUEST)
    );
    // The node first asks how the app is read as the first request comes.
    for reads in ["one-node", "agreed"] {
        let done = (true, "ok: ledger's shards installed it".to_owned());
        assert_eq!(on_ledger(ours, &["reads", "shop", reads]), done);
        let (said, signer) = http_signed(&addr, ("GET", "/ledger/shop/caller"), 1);
        let told = [b"principal ".as_slice(), signer.as_bytes()].concat();
        let shown = String::from_utf8_lossy(&said).into_owned();
        assert!(said.ends_with(&told), "{reads}: {shown}");
    }
    let (put, _) = http_signed(&addr, ("POST", "/ledger/shop/caller"), 1);
    assert!(put.starts_with(b"HTTP/1.1 200 "), "writes go on as before");
    assert!(console.quit().is_empty(), "nothing more");
}
