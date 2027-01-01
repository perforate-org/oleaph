//! What a space changes, as whoever keeps a copy of it elsewhere follows it.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use serde_json::{Value, json};

use super::apps::{committee_of_one, controlled_from, on_ledger};
use super::{ANSWER_TIMEOUT, Console, OLEAPH, ask_for, once};

/// One who follows a space, until this is gone.
struct Following {
    program: Child,
    lines: Receiver<Value>,
}

impl Following {
    /// One who joins with `joins`, and starts where `from` says.
    fn new(joins: &[&str], from: &[&str]) -> Self {
        let command = Command::new(OLEAPH)
            .arg("changes")
            .args(joins)
            .args(from)
            .stdout(Stdio::piped())
            .spawn();
        let mut program = command.unwrap();
        let out = BufReader::new(program.stdout.take().unwrap());
        let (says, heard) = channel();
        let _reading = thread::spawn(move || {
            let lines = out.lines().map_while(Result::ok);
            let mut values = lines.map(|line| serde_json::from_str(&line).unwrap());
            let _unheard = values.try_for_each(|value| says.send(value));
        });
        Self {
            program,
            lines: heard,
        }
    }

    /// The next line that tells of a change, or says that the copy is whole.
    fn next(&self) -> Value {
        self.lines.recv_timeout(ANSWER_TIMEOUT).unwrap()
    }

    /// The changes of the next line that has any, and when they were made.
    fn changed(&self) -> (String, Value) {
        loop {
            let line = self.next();
            let changes = line.get("changes").unwrap();
            if changes != &json!([]) {
                let at = line.get("at").and_then(Value::as_str).unwrap();
                assert_eq!(line.get("copying"), None, "{line}");
                return (at.to_owned(), changes.clone());
            }
        }
    }

    /// All that was there before, and the moment it is of.
    fn copied(&self) -> (String, Vec<Value>) {
        let mut held = Vec::new();
        loop {
            let line = self.next();
            let changes = line.get("changes").and_then(Value::as_array).unwrap();
            held.extend(changes.iter().cloned());
            if line.get("copying").is_none() {
                let at = line.get("at").and_then(Value::as_str).unwrap();
                return (at.to_owned(), held);
            }
        }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let _ended = self.program.kill();
        let _status = self.program.wait();
    }
}

fn does(console: &mut Console, line: &str) {
    drop(ask_for(console, line, 1, "ok"));
}

//= docs/changes.md#what-it-promises
//# The first line without it says that you have all that the space held at that
//# moment.
//= docs/changes.md#go-on-after-a-stop
//# start again with `--from` and that moment
//= docs/changes.md#what-it-costs
//# A space keeps nothing until you say `changes <name> kept`
#[test]
fn whoever_follows_a_space_has_all_it_holds_and_then_what_changes() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, _, peer) = controlled_from(dir.path(), afar.path());
    let joins = ["--dir", afar.path().to_str().unwrap(), "--peer", &peer];
    let (follows, why) = once("changes", &[joins.as_slice(), &["--from", "now"]].concat());
    assert!(!follows, "it keeps nothing yet: {why}");
    assert!(why.contains("`changes default kept`"), "{why}");

    does(&mut console, "put tea green");
    does(&mut console, "gql default INSERT (:Person {name: 'Ann'})");
    does(&mut console, "changes default kept");
    let following = Following::new(&joins, &[]);
    let (whole, held) = following.copied();
    let tea = json!({"op": "put", "key": "tea", "value": "green"});
    assert!(held.contains(&tea), "{held:?}");
    let node = held.iter().find_map(|change| change.get("node"));
    let node = node.unwrap_or_else(|| panic!("a node: {held:?}"));
    assert_eq!(node.get("labels"), Some(&json!(["Person"])));
    assert_eq!(node.get("properties"), Some(&json!({"name": "Ann"})));
    assert_eq!(held.len(), 2, "{held:?}");

    does(&mut console, "put tea black");
    let (first, blackened) = following.changed();
    let black = json!([{"op": "put", "key": "tea", "value": "black"}]);
    assert_eq!(blackened, black);
    assert!(whole < first, "{whole} {first}");
    drop(following);

    // What it missed since is told to whoever goes on.
    does(&mut console, "gql default MATCH (p:Person) SET p.age = 30");
    does(&mut console, "gql default MATCH (p:Person) DETACH DELETE p");
    let again = Following::new(&joins, &["--from", &first]);
    let (second, aged) = again.changed();
    let id = node.get("id").unwrap();
    let older = json!({"id": id, "labels": ["Person"], "properties": {"age": 30, "name": "Ann"}});
    assert_eq!(aged, json!([{"op": "put", "node": older}]));
    let (third, removed) = again.changed();
    assert_eq!(removed, json!([{"op": "delete", "node": {"id": id}}]));
    assert!(first < second && second < third, "{first} {second} {third}");
    let anew = Following::new(&joins, &["--from", &whole]);
    assert_eq!(anew.changed(), (first, black), "as often as it is asked");
}

#[test]
fn a_controller_of_a_bft_space_has_its_changes_told() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (afar.path(), afar.path());
    let (mut console, _, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", afar.path(), charter.as_str());
    let kept = on_ledger(ours, &["changes", "kept"]);
    assert_eq!(kept, (true, "ok: ledger's shards installed it".to_owned()));
    does(&mut console, "gql ledger INSERT (:Moss)");
    let joins = ["--dir", afar.path().to_str().unwrap()];
    let joins = [&joins[..], &["--charter", &charter, "--space", "ledger"]].concat();
    let following = Following::new(&joins, &[]);
    let (_, held) = following.copied();
    assert_eq!(held.len(), 1, "{held:?}");
    let labels = held
        .first()
        .and_then(|change| change.pointer("/node/labels"));
    assert_eq!(labels, Some(&json!(["Moss"])));
    does(&mut console, "gql ledger MATCH (m:Moss) SET m.age = 3");
    let (_, changes) = following.changed();
    assert_eq!(
        changes.pointer("/0/node/properties"),
        Some(&json!({"age": 3}))
    );
}
