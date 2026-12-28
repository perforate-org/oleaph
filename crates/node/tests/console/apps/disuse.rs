//! What a cluster keeps of the versions of apps that nothing runs any more.

use std::path::Path;

use oleaph_raft::Backup;
use oleaph_shard::ShardId;
use oleaph_storage::Digest;

use super::apps::WEB_GUEST;
use super::{Console, ask_for};

/// Whether the meta shard of `console`'s cluster has the body of `digest`, by
/// a backup it writes in a new directory in `backups`.
fn has(console: &mut Console, backups: &Path, digest: Digest) -> bool {
    let dir = &backups.join(std::fs::read_dir(backups).unwrap().count().to_string());
    let written = console.ask(&format!("backup {}", dir.display()), 1);
    assert!(written.starts_with("ok: "), "{written}");
    let backup = Backup::read(dir).unwrap();
    let mut shards = backup.shards();
    let meta = shards.find(|state| state.shard().id() == ShardId::META);
    let found = oleaph_meta::module(meta.unwrap().kv(), digest).unwrap();
    found.is_some()
}

#[test]
fn the_body_of_an_app_goes_once_no_replica_goes_back_to_it() {
    let (dir, backups) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ports = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let mut console = Console::start(&ports, dir.path());
    let digest = Digest::component(&std::fs::read(WEB_GUEST).unwrap());
    let backups = backups.path();
    let install = format!("install default site {WEB_GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    drop(ask_for(&mut console, "uninstall default site", 1, "ok"));
    for chore in ["keep", "beat", "check"] {
        console.after(chore);
    }
    assert!(
        has(&mut console, backups, digest),
        "a replica may start before it"
    );
    // Enough for the shard to take an image.
    for number in 0..5_100 {
        let put = format!("put key{number} {number:0>100}");
        drop(ask_for(&mut console, &put, 1, "ok at"));
    }
    assert!(
        console.rounds_until("beat check", |console| !has(console, backups, digest)),
        "deleted"
    );
    // Whoever installs it again sends it whole.
    drop(ask_for(&mut console, &install, 1, "ok: "));
    assert!(has(&mut console, backups, digest), "recorded again");
    assert!(console.quit().is_empty(), "nothing more");
}
