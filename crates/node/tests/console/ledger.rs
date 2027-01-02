//! What becomes of the shard s40, a ledger, whose committee is the node of
//! the console alone: it starts as its charter says, splits, goes on under
//! other keys and is handed over.

use std::path::Path;
use std::process::{Command, Stdio};

use super::{
    Console, OLEAPH, alone, amend, awaited, conveying, enrolment_key_of, http_get, key_of,
    metrics_at, renewal, vote_key_of,
};

/// Has s40, which the node `console` runs alone with its files in `dir`,
/// follow the registry s90, whose committee sets a ceiling of one byte
/// through the registration `file`, so that s40 splits: at `half`, the
/// key that halves it, and no further.
pub(super) fn split_ledger(console: &mut Console, dir: &Path, (file, half): (&str, &str)) {
    assert_eq!(
        console.ask("divide 40", 1),
        "error: s40 follows no registry",
        "not yet"
    );
    let vouchers = console.ask("vouchers", 4);
    let peer = vouchers
        .lines()
        .skip_while(|line| !line.starts_with("peer 90 "))
        .collect::<Vec<_>>()
        .join("\n");
    amend(console, dir, 0, &peer);
    amend(console, dir, 1, "follow 90");
    let followed = awaited(console, "endorse follow", ("terms", 2), |terms| {
        terms.contains("follow s90")
    });
    assert!(followed.contains("follow s90"), "{followed}");
    assert_eq!(console.ask("divide 40", 1), "none to split", "small yet");
    // The node endorses splits on its own, too, every ten seconds: right
    // after such a round, so that this one does not find it done.
    console.after("endorse");
    require_of_shards(console, file, (1, "1B"));
    // The ceiling counts once the committee attested to the state that
    // holds it, which it does a little after it applied it.
    let mut divided = String::new();
    let _done = console.rounds_until("reap", |console| {
        divided = console.ask("divide 40", 1);
        divided != "none to split"
    });
    assert_eq!(
        divided,
        format!("ok: endorsed splitting s40 at {half}"),
        "at the key that halves it"
    );
    assert_eq!(
        console.ask("divide 40", 1),
        "none to split",
        "endorsed already"
    );
    // So that neither half splits again.
    require_of_shards(console, file, (2, "64MiB"));
    // The node, a member of the registry's committee, records the split
    // on its own, and starts the new shard's replica once s40 follows.
    let born = awaited(console, "endorse follow", ("divide 91", 1), |shown| {
        shown == "none to split"
    });
    assert_eq!(born, "none to split", "s91 runs here, with one key");
    let recorded = console.ask("registry 90", 3);
    assert!(recorded.contains("\ns91 epoch 0 "), "{recorded}");
}

/// Has the registry s90 let a committee go on for a second under the same
/// keys, so that s40, which the node `console` runs alone with its files in
/// `dir`, goes on under others by itself, again and again.
pub(super) fn renew_ledger(console: &mut Console, dir: &Path, file: &str) {
    let before = std::fs::read(dir.join("votes").join("40")).unwrap();
    require_of_shards(console, file, (3, "64MiB 1s"));
    let renewed = |terms: &str| !terms.contains("s40 epoch 0 ");
    let recorded = awaited(console, "endorse follow", ("registry 90", 3), renewed);
    assert!(renewed(&recorded), "{recorded}");
    let after = std::fs::read(dir.join("votes").join("40")).unwrap();
    assert_ne!(before, after, "the key before is gone");
}

/// Has the registry s90 require `words` of its shards, a ceiling and, if
/// they say one, a term, through the registration `file`, the `serial`th
/// that says so.
fn require_of_shards(console: &mut Console, file: &str, (serial, words): (u64, &str)) {
    let requirements = format!("registry 90\nrequirements {serial} 0 0 0 any any 50 8 3 {words}\n");
    std::fs::write(file, &requirements).unwrap();
    let vouch = console.ask(&format!("vouch {file}"), 1);
    std::fs::write(file, format!("{requirements}{vouch}\n")).unwrap();
    let set = console.ask(&format!("register {file}"), 1);
    assert!(set.starts_with("ok: the registry is at version "), "{set}");
}

/// Has s40 hand its keys from `a` to `m` over to s91, both of which the
/// node `console` runs alone, and then a handover back pass uncarried.
pub(super) fn hand_ledger_over(console: &mut Console) {
    assert_eq!(
        console.ask("carry ledger 40", 1),
        "error: s40 is to hand over nothing",
        "not yet"
    );
    let convey = |from, to, by: &str| format!("convey {from} {to} a..m {by}");
    assert_eq!(
        console.ask(&convey(91, 40, "within 300000"), 1),
        "error: s91 cannot hand that over to s40",
        "which it does not hold"
    );
    let consented = console.ask(&convey(40, 91, "within 300000"), 1);
    let until = consented.strip_prefix("ok: consented as a member of s40 and s91 ");
    let until = until.unwrap_or_else(|| panic!("{consented}"));
    let again = console.ask(&convey(40, 91, until), 1);
    assert_eq!(again, "none to consent to", "{consented}");
    // The node, a member of the registry's committee, opens it on its own.
    conveying(console, 2);
    let carried = console.ask("carry ledger 40", 1);
    assert!(
        carried.starts_with("ok: handed over [a, m) from s40 at e1 to s91 at e1 "),
        "{carried}"
    );
    conveying(console, 0);

    let back = console.ask(&convey(91, 40, "within 10000"), 1);
    assert!(
        back.starts_with("ok: consented as a member of s91 and s40 until "),
        "{back}"
    );
    conveying(console, 2);
    // No one carries it.
    conveying(console, 0);
}

//= docs/bft.md#when-a-disk-fails
//# It keeps no other shard and no other member from anything.
#[test]
fn a_ledger_whose_files_are_damaged_keeps_no_other_from_anything() {
    let dir = tempfile::tempdir().unwrap();
    let charters = [40, 41].map(|shard| {
        let charter = dir.path().join(format!("charter{shard}"));
        let member = alone(dir.path(), shard, "127.0.0.1:1");
        std::fs::write(&charter, format!("shard {shard}\n{member}")).unwrap();
        charter.to_str().unwrap().to_owned()
    });
    let args = ["--id", "1", "--listen", "127.0.0.1:0"];
    let args = [&args[..], &["--bft", &charters[0], "--bft", &charters[1]]].concat();
    let mut whole = Console::start(&args, dir.path());
    // Which has it write a block that holds its next key.
    let _proposal = renewal(&mut whole, 40);
    assert!(whole.quit().is_empty(), "nothing more");
    let ledger = dir.path().join("bft/40");
    for file in std::fs::read_dir(ledger.join("blocks")).unwrap() {
        let file = file.unwrap().path();
        let mut held = std::fs::read(&file).unwrap();
        held.iter_mut().take(64).for_each(|byte| *byte ^= 0xff);
        std::fs::write(&file, held).unwrap();
    }

    let mut console = Console::start(&args, dir.path());
    let shown = console.ask("committees", 4);
    assert!(
        shown.starts_with("s40 epoch 0, level 1, without a vote: "),
        "{shown}"
    );
    assert!(shown.contains("\ns41 epoch 0, level 1\n"), "{shown}");
    assert!(ledger.join("damaged").is_dir(), "kept for a look");
    let proposal = renewal(&mut console, 41);
    let file = dir.path().join("proposal");
    std::fs::write(&file, &proposal).unwrap();
    let endorsement = console.ask(&format!("endorse {}", file.display()), 1);
    std::fs::write(&file, format!("{proposal}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("change {}", file.display()), 1),
        "ok: s41 goes on in epoch 1",
        "as ever"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// What a node that keeps its files in `dir` says as it will not start by
/// `charter`.
fn refused(charter: &Path, dir: &Path) -> String {
    let output = Command::new(OLEAPH)
        .args(["run", "--id", "1", "--listen", "127.0.0.1:0", "--bft"])
        .arg(charter)
        .arg("--dir")
        .arg(dir)
        .output()
        .unwrap();
    assert!(!output.status.success(), "fails");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn a_node_runs_the_bft_shards_its_charters_seat_it_in() {
    let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (transport, vote) = (key_of(dir.path()), vote_key_of(dir.path(), 40));
    assert!(vote.starts_with("ml-dsa-65-ed25519:"), "a key: {vote}");
    assert_ne!(vote, transport, "of its own");
    assert_eq!(vote, vote_key_of(dir.path(), 40), "drawn once");
    assert_ne!(vote, vote_key_of(dir.path(), 41), "for one shard");
    let charter = dir.path().join("charter");

    // A charter that seats the node under keys not its own.
    let swapped = format!("member 1 127.0.0.1:1 {vote} {transport} alice\n");
    std::fs::write(&charter, format!("shard 40\n{swapped}")).unwrap();
    let stderr = refused(&charter, other.path());
    assert!(
        stderr.contains("another transport key"),
        "explains: {stderr}"
    );

    // Under a key it does not vote with there it runs, and says so: a node
    // whose disk lost that key serves its other shards.
    let enrolment = enrolment_key_of(dir.path());
    let another = format!("member 1 127.0.0.1:1 {transport} {enrolment} alice\n");
    std::fs::write(&charter, format!("shard 40\n{another}")).unwrap();
    let errors = dir.path().join("errors");
    let mute = ["--id", "1", "--listen", "127.0.0.1:0", "--bft"];
    let mute = [&mute[..], &[charter.to_str().unwrap()]].concat();
    let says = |args: &[&str]| {
        let into = Stdio::from(std::fs::File::create(&errors).unwrap());
        let answers = Console::telling(args, dir.path(), into).quit();
        (answers, std::fs::read_to_string(&errors).unwrap())
    };
    let (_, said) = says(&mute);
    assert!(said.contains("--vote"), "explains: {said}");
    std::fs::remove_dir_all(dir.path().join("bft/40")).unwrap();

    // A committee of one runs, and runs again from its journal.
    let seat = alone(dir.path(), 40, "127.0.0.1:1");
    std::fs::write(&charter, format!("shard 40\n{seat}")).unwrap();
    let charter = charter.to_str().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--bft", charter];
    let (answers, vain) = says(&args);
    assert!(answers.is_empty(), "runs");
    assert!(!vain.contains("--vote"), "it votes: {vain}");
    assert!(dir.path().join("bft/40").is_dir(), "its journal");
    let args = [&args[..], &["--metrics", "127.0.0.1:0"]].concat();
    let mut again = Console::start(&args, dir.path());
    let page = http_get(&metrics_at(&again), "/metrics");
    let abreast = "oleaph_committee_member_behind{shard=\"40\"} 0\n";
    assert!(page.contains(abreast), "of itself alone: {page}");
    let backup = other.path().join("backup");
    let told = again.ask(&format!("backup {}", backup.display()), 1);
    assert!(told.starts_with("ok: 0 shards in "), "{told}");
    assert!(told.contains("1 BFT shards are not in it"), "{told}");
    assert!(again.quit().is_empty(), "again");
}
