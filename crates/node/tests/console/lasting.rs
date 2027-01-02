//! An archive copied outside its cluster, and restored from there once both are
//! gone.

use oleaph_node::args::{Invocation, parse};
use oleaph_program::{Program, Programs};

use super::archive::{archived, archived_until, chartered, past, rewound};
use super::objects::{SECRET, answering, keeping, s3, sealing, seated};
use super::{Console, ask_for, once};

/// Has the archive that `options` tell hold a program, made at `path`: a node
/// that is built for tests puts none there.
fn run_by(options: &[&str], path: &std::path::Path) {
    let line = [&["archive"], options].concat();
    let line = line.into_iter().map(str::to_owned);
    let Ok(Invocation::Archive(place)) = parse(line) else {
        panic!("an archive: {options:?}");
    };
    std::fs::write(path, "a program").unwrap();
    let program = Program::at(path).unwrap();
    let archive = place.open().unwrap();
    Programs::of(archive.vault()).note(&program).unwrap();
}

/// Where an archive is, where it is copied to, and where it comes back.
struct Lasting {
    dir: tempfile::TempDir,
    /// The file that says where the places are, and that of the key that seals
    /// what is put there and in the archives.
    told: [String; 2],
}

impl Lasting {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).display().to_string();
        let places = format!("nas {}\nfar {}\n", at("nas"), at("far"));
        std::fs::write(at("places"), places).unwrap();
        let told = [at("places"), sealing(dir.path())];
        Self { dir, told }
    }

    fn at(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    /// The archive called `name`, sealed, as options tell it.
    fn archive(&self, name: &str) -> [String; 3] {
        let [_, seal] = &self.told;
        [self.at(name), "--archive-seal".to_owned(), seal.clone()]
    }

    /// A round of the keeper that copies `archive`.
    fn copy(&self, archive: &[&str]) -> (bool, String) {
        let [places, seal] = &self.told;
        let keeping = [places, "--seal", seal, "--once", "--as", "tokyo"];
        once("keeper", &[&keeping[..], &["--archive"], archive].concat())
    }

    /// Has the copy of the archive, which is all that is left, come back to
    /// `archive`: what the command says.
    fn bring(&self, archive: &[&str]) -> (bool, String) {
        let [places, seal] = &self.told;
        let (shown, copies) = once("kept", &[places, "--seal", seal]);
        assert!(shown, "{copies}");
        assert_eq!(copies.lines().count(), 2, "{copies}");
        let mut words = copies.split(' ');
        let copy = words.next().unwrap();
        let start = format!("{copy} at nas: the archive of tokyo, ");
        assert!(copies.starts_with(&start), "{copies}");
        let from = [copy, "from", places, "--seal", seal, "--archive"];
        once("bring", &[&from[..], archive].concat())
    }
}

/// `args`, borrowed.
fn args(args: &[String; 3]) -> [&str; 3] {
    args.each_ref().map(String::as_str)
}

/// Asks the node at `addr` that `console` is of for `/notes/long.typ` until it
/// has it, which is `long`.
fn has(console: &mut Console, addr: &str, long: &str) {
    let mut got = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            got = s3(addr, ("GET", "/notes/long.typ"), SECRET, "");
            got.starts_with("HTTP/1.1 200 ")
        }),
        "{got:.200}"
    );
    assert!(got.ends_with(long), "{got:.200}");
}

//= docs/copies.md#copy-the-whole-database
//# The keeper can copy the archive too: all keys, graphs and buckets of the
//# cluster
#[test]
fn a_cluster_comes_back_from_copies_of_its_archive() {
    let (lasting, old, new) = (
        Lasting::new(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (ours, back) = (lasting.archive("ours"), lasting.archive("back"));
    let (ours, back) = (args(&ours), args(&back));
    let (whole, none) = lasting.copy(&ours);
    let not_yet = "the archive at far: not copied: the archive holds no moment to copy yet";
    assert!(!whole && none.contains(not_yet), "{none}");

    let (mut first, addr) = keeping(old.path(), &[&["--archive"], &ours[..]].concat());
    drop(ask_for(&mut first, "put apple red", 1, "ok at"));
    drop(ask_for(&mut first, "split m", 1, "ok"));
    drop(ask_for(&mut first, "put melon green", 1, "ok at"));
    // Its body lies in chunks beside the shard.
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    assert!(
        first.rounds_until("keep", |_| {
            put = s3(&addr, ("PUT", "/notes/long.typ"), SECRET, &long);
            put.starts_with("HTTP/1.1 200 ")
        }),
        "{put}"
    );
    let mut said = String::new();
    for _ in 0..2 {
        assert_eq!(first.ask("after archive", 1), "ok: archive ran");
    }
    assert!(
        first.rounds_until("archive", |_| {
            let (copied, shown) = lasting.copy(&ours);
            said = shown;
            copied
        }),
        "{said}"
    );
    for (line, place) in said.lines().zip(["far", "nas"]) {
        let start = format!("the archive of tokyo at {place}: ");
        assert!(line.starts_with(&start), "{said}");
    }
    assert!(first.quit().is_empty(), "nothing more");
    for gone in [old.path().to_owned(), lasting.at("ours").into()] {
        std::fs::remove_dir_all(gone).unwrap();
    }

    let (brought, shown) = lasting.bring(&back);
    assert!(brought, "{shown}");
    assert!(shown.contains(" objects put, 0 there already, "), "{shown}");
    let (_, covered) = shown.trim().rsplit_once("\nit gives back ").unwrap();
    assert_eq!(archived(&back).trim(), covered);
    let then = archived_until(covered);
    let rewinding = [&["--restore"], &back[..], &["--at", then]].concat();
    let (mut second, again) = answering(new.path(), &rewinding);
    assert_eq!(ask_for(&mut second, "get apple", 1, "red"), "red");
    assert_eq!(ask_for(&mut second, "get melon", 1, "green"), "green");
    has(&mut second, &again, &long);
    assert!(second.quit().is_empty(), "nothing lost, nothing more");

    // What does not come back whole is told.
    for place in ["nas", "far"] {
        let copies = lasting.dir.path().join(place).join("copy");
        let copy = std::fs::read_dir(copies).unwrap().next().unwrap().unwrap();
        std::fs::remove_dir_all(copy.path().join("bundle")).unwrap();
    }
    let anew = lasting.archive("anew");
    let (whole_again, why) = lasting.bring(&args(&anew));
    assert!(!whole_again && why.contains("not all came back"), "{why}");
}

//= docs/copies.md#copy-the-whole-database
//# Members of a `bft` committee each copy their own archive
#[test]
fn a_bft_space_comes_back_from_copies_of_its_archive() {
    let (lasting, old, new) = (
        Lasting::new(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (ours, back) = (lasting.archive("ours"), lasting.archive("back"));
    let (ours, back) = (args(&ours), args(&back));
    let states = lasting.dir.path();
    let ledger = states.join("ledger");
    let ledger = chartered(old.path(), &ledger, "shard 40\nspace 7 ledger\n");
    let sending = [&["--archive"], &ours[..]].concat();
    let (mut first, addr) = seated(old.path(), &ledger, "ledger", &sending);
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    for (path, body) in [("/notes", ""), ("/notes/long.typ", long.as_str())] {
        assert!(
            first.rounds_until("keep", |_| {
                put = s3(&addr, ("PUT", path), SECRET, body);
                put.starts_with("HTTP/1.1 200 ")
            }),
            "{path}: {put}"
        );
    }
    let before = past(&mut first, &ours, "");
    let shown_past = past(&mut first, &ours, &before);
    let (is_read, none) = once("program", &ours);
    assert!(is_read && none == "no program is there", "{none}");
    run_by(&ours, &states.join("program"));
    let (copied, said) = lasting.copy(&ours);
    assert!(copied, "{said}");
    assert!(first.quit().is_empty(), "nothing more");
    std::fs::remove_dir_all(lasting.at("ours")).unwrap();

    let (brought, shown) = lasting.bring(&back);
    assert!(brought, "{shown}");
    let taken = states.join("taken");
    let to = ["--to", taken.to_str().unwrap()];
    let (is_there, told) = once("program", &[&back[..], &to].concat());
    assert!(is_there, "{told}");
    assert_eq!(std::fs::read(&taken).unwrap(), b"a program");
    let covered = shown.lines().find(|line| line.contains("s40 (bft): "));
    let covered = covered.unwrap_or_else(|| panic!("of the shard: {shown}"));
    let then = archived_until(covered);
    assert!(then >= shown_past.as_str(), "{shown}");
    let restored = rewound(&back, &ledger.1, then, states);
    assert!(!restored.contains("lacks"), "{restored}");
    let lines = format!("shard 41\nspace 8 again\n{restored}");
    let again = chartered(new.path(), &states.join("again"), &lines);
    let (mut second, anew) = seated(new.path(), &again, "again", &[]);
    has(&mut second, &anew, &long);
    assert!(second.quit().is_empty(), "nothing more");
}
