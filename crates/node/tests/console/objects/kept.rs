//! Buckets copied outside their cluster, and brought back into another.

use std::path::Path;

use super::{KEY, SECRET, answering, keeping, making, s3, sealing};
use crate::{Console, http_get, key_of, metrics_at, once};

/// Two places outside any cluster: a directory, `nas`, and a bucket of another
/// provider, `far`.
struct Places {
    dir: tempfile::TempDir,
    store: Console,
    /// The file that says where they are, and that of the key that seals what
    /// is put there.
    told: [String; 2],
}

impl Places {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (store, addr) = keeping(dir.path(), &[]);
        let at = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        std::fs::write(at("access.key"), format!("{KEY} {SECRET}\n")).unwrap();
        let far = format!("far http://{addr}/notes/oleaph {}", at("access.key"));
        std::fs::write(at("places"), format!("nas {}\n{far}\n", at("nas"))).unwrap();
        let told = [at("places"), sealing(dir.path())];
        Self { dir, store, told }
    }

    /// `before` them, as the command line tells them, and `after`.
    fn told<'a>(&'a self, before: &[&'a str], after: &[&'a str]) -> Vec<&'a str> {
        let [places, seal] = &self.told;
        [before, &[places, "--seal", seal], after].concat()
    }

    /// The copies `oleaph kept` shows.
    fn kept(&self) -> String {
        let (shown, copies) = once("kept", &self.told(&[], &[]));
        assert!(shown, "{copies}");
        copies
    }

    /// Where the directory `place` has the bundles of `copy`.
    fn bundles(&self, place: &str, copy: &str) -> std::path::PathBuf {
        let copy = self.dir.path().join(place).join("copy").join(copy);
        copy.join("bundle")
    }

    /// Loses the bundles that the directory `place` has of `copy`.
    fn lose(&self, place: &str, copy: &str) {
        std::fs::remove_dir_all(self.bundles(place, copy)).unwrap();
    }

    /// Runs `oleaph <command>` with the file of the places, and `args`.
    fn run(&self, command: &str, args: &[&str]) -> (bool, String) {
        let [places, _] = &self.told;
        once(command, &[&[places.as_str()], args].concat())
    }

    /// Carries `copy` from the directory `nas` to another, `new`, with all its
    /// moments, and has what `nas` then damages told, and put again.
    fn tend(&self, copy: &str) {
        let line = format!("new {}\n", self.dir.path().join("new").display());
        let [list, _] = &self.told;
        let known = std::fs::read_to_string(list).unwrap();
        std::fs::write(list, known + &line).unwrap();
        let (carried, shown) = self.run("carry", &["from", "nas", "to", "new"]);
        assert!(carried && shown.starts_with(copy), "{shown}");
        assert!(shown.ends_with(" bytes, 0 there already"), "{shown}");

        let check = |args: &[&str]| self.run("check", args);
        let (sound, all) = check(&[]);
        assert!(sound && all.lines().count() == 3, "{all}");
        self.damage(copy);
        let (still_sound, told) = check(&["at", "nas"]);
        assert!(!still_sound, "{told}");
        assert!(told.contains("oleaph: not all is whole\nnas: "), "{told}");
        assert!(told.contains(": it was not put again"), "{told}");
        let (mended, again) = check(&["at", "nas", "--mend"]);
        assert!(mended, "{again}");
        assert!(again.contains(": it was put again"), "{again}");
        assert!(check(&["at", "nas"]).0, "it stays so");
    }

    /// Has what is too old removed from `copy`: nothing is.
    fn prune(&self, copy: &str) {
        let at = |place| once("prune", &self.told(&[], &["--days", "1", "at", place]));
        let (pruned, told) = at("nas");
        assert!(pruned, "{told}");
        let nothing = format!("{copy} at nas: 0 files removed, 0 bytes\nall is pruned");
        assert!(told.ends_with(&nothing), "{told}");
        assert!(!told.contains("far"), "{told}");
        let (known, why) = at("gone");
        assert!(!known && why.contains("gone"), "{why}");
    }

    /// Cuts the bundles short that the directory `nas` has of `copy`.
    fn damage(&self, copy: &str) {
        for bundle in std::fs::read_dir(self.bundles("nas", copy)).unwrap() {
            std::fs::write(bundle.unwrap().path(), "short").unwrap();
        }
    }
}

/// A cluster of one node that keeps a bucket, `notes`, and a client of it.
struct Cluster {
    console: Console,
    /// Where it answers S3 requests.
    addr: String,
    /// Where it serves its metrics.
    metrics: String,
    /// What a client of it names to join.
    joining: Vec<String>,
}

impl Cluster {
    fn found(dir: &Path) -> Self {
        let client = dir.join("client");
        let allowed = key_of(&client);
        let args = ["--found", "--client", &allowed, "--metrics", "127.0.0.1:0"];
        let (mut console, addr) = answering(dir, &args);
        let metrics = metrics_at(&console);
        making(&mut console, &addr);
        let members = console.ask("members", 4);
        let at = members
            .lines()
            .nth(1)
            .and_then(|voter| voter.split_whitespace().nth(2))
            .unwrap_or_else(|| panic!("an address: {members}"));
        let peer = format!("1={at},{}", key_of(&dir.join("node")));
        let client = client.to_str().unwrap().to_owned();
        let joining = vec!["--dir".to_owned(), client, "--peer".to_owned(), peer];
        Self {
            console,
            addr,
            metrics,
            joining,
        }
    }

    /// What `oleaph <command>` with `args` says as its client, once it
    /// succeeded.
    fn told(&self, command: &str, args: &[&str]) -> String {
        let (succeeded, told) = self.run(command, args);
        assert!(succeeded, "{told}");
        told
    }

    /// Runs `oleaph <command>` with `args`, as its client.
    fn run(&self, command: &str, args: &[&str]) -> (bool, String) {
        let joining = self.joining.iter().map(String::as_str);
        once(
            command,
            &args.iter().copied().chain(joining).collect::<Vec<_>>(),
        )
    }

    /// The metrics that say how far the copy of `notes` at `place` is.
    fn standing(&self, place: &str) -> Vec<String> {
        let page = http_get(&self.metrics, "/metrics");
        let labels = format!("{{space=\"default\",bucket=\"notes\",place=\"{place}\"}}");
        let lines = page.lines().filter(|line| line.contains(&labels));
        lines.map(|line| line.replace(&labels, "")).collect()
    }

    /// Asks its S3 entry point.
    fn s3(&self, request: (&str, &str), body: &str) -> String {
        s3(&self.addr, request, SECRET, body)
    }
}

/// What a line of `oleaph kept` says of a copy: its name, and the rest.
fn copies(shown: &str) -> [(&str, &str); 2] {
    let lines = shown.lines().filter_map(|line| line.split_once(' '));
    let copies: Vec<(&str, &str)> = lines.collect();
    let copies = copies.try_into();
    copies.unwrap_or_else(|_| panic!("two copies: {shown}"))
}

//= docs/copies.md#copies-outside-the-cluster
//# One such place and a key file are enough to get everything back after the
//# cluster is gone.
#[test]
fn a_bucket_comes_back_from_its_copies_once_its_cluster_is_gone() {
    let (places, old, new) = (
        Places::new(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let first = Cluster::found(old.path());
    let long = "typst ".repeat(400_000);
    for (key, body) in [("/notes/plan.typ", "= Plan"), ("/notes/long.typ", &long)] {
        let put = first.s3(("PUT", key), body);
        assert!(put.starts_with("HTTP/1.1 200 "), "{put}");
    }
    let round = places.told(&[], &["--once"]);
    assert_eq!(first.told("keep", &["notes"]), "notes: copied nowhere");
    assert_eq!(first.told("keeper", &round), "no bucket is to be copied");
    assert_eq!(places.kept(), "no copies");

    let asked = first.told("keep", &["notes", "at", "nas", "at", "far"]);
    let not_yet = "notes at far: not copied yet\nnotes at nas: not copied yet";
    assert_eq!(asked, not_yet);
    let is_asked = "oleaph_bucket_copy_asked 1";
    assert_eq!(first.standing("nas"), [is_asked]);
    let copied = first.told("keeper", &round);
    let standing = first.standing("nas");
    let [asked_still, of] = &standing[..] else {
        panic!("it is copied: {standing:?}");
    };
    let of = of.strip_prefix("oleaph_bucket_copied_timestamp_seconds 1");
    assert!(asked_still == is_asked && of.is_some(), "{standing:?}");
    let holds = format!("2 objects, {} bytes, as of ", long.len() + 6);
    for (line, place) in copied.lines().zip(["far", "nas"]) {
        let start = format!("notes at {place}: {holds}");
        assert!(line.starts_with(&start), "{copied}");
    }
    assert_eq!(first.told("keep", &["notes"]), copied);
    let shown = places.kept();
    let [(copy, at_nas), (same, at_far)] = copies(&shown);
    assert_eq!(copy, same, "{shown}");
    let start = format!("at nas: notes of default, {holds}");
    assert!(at_nas.starts_with(&start), "{shown}");
    assert!(at_far.starts_with("at far: notes of default, "), "{shown}");
    let (_, then) = at_nas.rsplit_once(' ').unwrap();

    // The next copy holds what changed since; the moment before stays.
    let removed = first.s3(("DELETE", "/notes/long.typ"), "");
    assert!(removed.starts_with("HTTP/1.1 204 "), "{removed}");
    let more = first.told("keep", &["notes", "at", "nas", "at", "far", "at", "gone"]);
    assert!(more.contains("notes at gone: not copied yet"), "{more}");
    let (whole, said) = first.run("keeper", &round);
    assert!(!whole, "{said}");
    for part in [
        "oleaph: not all is copied\n",
        "notes at nas: 1 objects, 6 bytes",
        "notes at gone: not copied: the keeper knows no such place",
    ] {
        assert!(said.contains(part), "{said}");
    }
    assert!(first.console.quit().is_empty(), "nothing more");

    places.tend(copy);
    places.prune(copy);

    // Two of the places lost their bundles, too.
    places.lose("nas", copy);
    places.lose("new", copy);
    let second = Cluster::found(new.path());
    let from = [copy, "from"];
    let again = second.told("bring", &places.told(&from, &["--at", then, "to", "again"]));
    let brought = format!("again: 2 objects put, 0 there already, as of {then} at ");
    assert!(again.starts_with(&brought), "{again}");
    assert!(!again.contains("without"), "{again}");
    let got = second.s3(("GET", "/again/long.typ"), "");
    assert!(
        got.starts_with("HTTP/1.1 200 ") && got.ends_with(&long),
        "{got:.200}"
    );
    let last = second.told("bring", &places.told(&from, &["to", "last"]));
    assert!(last.starts_with("last: 1 objects put, "), "{last}");
    assert!(second.console.quit().is_empty(), "nothing more");
    assert!(places.store.quit().is_empty(), "nothing more");
}
