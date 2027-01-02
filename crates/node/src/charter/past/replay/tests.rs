use std::collections::BTreeMap;
#[cfg(feature = "wasm")]
use std::path::PathBuf;

use oleaph_raft::Likeness;
use oleaph_shard::ShardId;
#[cfg(feature = "wasm")]
use oleaph_storage::{Command, WriteBatch};

use super::{Course, Unplayed, astray};

#[cfg(feature = "wasm")]
const SHOP: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../procedures/wasm/tests/guest.wasm"
));

/// A call of the procedure `procedure` of the app, with `args`.
#[cfg(feature = "wasm")]
fn called(procedure: &str, args: &[&str]) -> oleaph_storage::Call {
    let args = args.iter().map(|arg| arg.as_bytes().to_vec());
    let app = "shop".parse().unwrap();
    oleaph_storage::Call::app(app, procedure.into(), vec![b"a".to_vec()], args.collect())
}

/// An app asks two things of a daemon.
#[cfg(feature = "wasm")]
fn first(_: &oleaph_net::Replica) -> Vec<Command> {
    use oleaph_storage::Install;

    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: SHOP.to_vec(),
    };
    vec![
        Command::Kv(WriteBatch::new().put("b", "1")),
        Command::Install(install),
        Command::Call(called("mail", &["bot", "/", ""])),
        Command::Call(called("mail", &["clerk", "/", ""])),
    ]
}

/// A call as it runs across shards, and what else the tests of whole nodes have
/// none of.
#[cfg(feature = "wasm")]
fn then(replica: &oleaph_net::Replica) -> Vec<Command> {
    use oleaph_graph::{Change, Vgp};
    use oleaph_shard::SpaceId;
    use oleaph_storage::{
        Ahead, Claim, Deadline, Decide, Decision, Hand, Moments, Primary, Scout, Span, TxnId,
        Version,
    };

    let now = replica.read_local(|state| state.kv().now());
    let late = now.after(std::time::Duration::from_secs(60));
    let call = called("add", &["2"]);
    let kept = replica.read_local(|state| state.kv().resolve(&call, now));
    let release = kept.unwrap().unwrap().release().unwrap();
    let counted = "app/shop/an";
    let mut read = Scout::default();
    read.read(counted.into(), None);
    let shards = vec![(Span::FULL.into(), Version::ZERO)];
    let claim = Claim::new((SpaceId::DEFAULT, call), (release, now), read, shards);
    let (id, primary) = (TxnId::new(7), Primary::new(SpaceId::DEFAULT, counted));
    let ahead = Ahead::new((id, primary.clone(), late), claim.unwrap(), 0).unwrap();
    let commit = Decision::Commit(Moments::since(Deadline::from_nanos(0)));
    let vertex = Change::AddNode {
        vgp: Vgp::new(1),
        labels: Vec::new(),
    };
    vec![
        Command::Ahead(Box::new(ahead)),
        Command::Decide(Decide::new(id, primary, late, commit)),
        Command::Graph(vertex),
        Command::Hand(Hand::Sweep),
    ]
}

/// What comes of the mails that the shard `replica` keeps awaits: one is
/// answered, and the other given up.
#[cfg(feature = "wasm")]
fn answers(replica: &oleaph_net::Replica) -> Vec<Command> {
    use oleaph_storage::{Mailed, Outcalled, Unanswered};

    let awaited = replica.read_local(|state| {
        let sent = state.kv().outbox().map(|(id, sent)| {
            let posted = sent.outcall().mail().unwrap().posted().unwrap();
            (id, posted.id())
        });
        sent.collect::<Vec<_>>()
    });
    let [(_, mail), (other, _)] = awaited[..] else {
        panic!("{awaited:?}");
    };
    let answered = Mailed::new(mail, b"app/shop/a".to_vec(), Err(Unanswered::Failed));
    vec![
        Command::Mailed(answered),
        Command::Outcalled(Outcalled::new(other, Err(Unanswered::GivenUp))),
    ]
}

/// What the replica came to is in the image that it takes at the end.
#[cfg(feature = "wasm")]
#[tokio::test(flavor = "multi_thread")]
async fn commands_that_few_give_play_to_what_they_were() {
    use oleaph_consensus::Replicated as _;
    use oleaph_raft::{Archive, NodeId};
    use oleaph_storage::Outcome;

    use super::{Telling, entries};
    use crate::chores::install::discard::tests::{founded, leading};

    let (home, kept) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Played again elsewhere too: `tests/console/doors/recording.rs`.
    let to = std::env::var_os("OLEAPH_RECORDINGS").map_or_else(
        || kept.path().to_owned(),
        |root| PathBuf::from(root).join("commands_that_few_give"),
    );
    std::fs::create_dir_all(to.join("charters")).unwrap();
    let archive = Archive::new(to.join("archive"));
    crate::speak(home.path()).unwrap();
    let (store, _server) = founded(home.path());
    let _meta = leading(&store, ShardId::META).await;
    let replica = leading(&store, ShardId::FIRST).await;
    let round = || {
        let replicas = store.replicas();
        let now = || replica.read_local(|state| state.kv().now());
        let sent = archive.round(NodeId::new(1), &replicas, now);
        sent.unwrap()
    };
    archive.claim().unwrap();
    let _first = round();
    let mut names = Vec::new();
    for given in [first, then, answers] {
        for command in given(&replica) {
            let name = format!(" {} ", command.kind());
            let came = replica.propose(command).await.unwrap();
            assert!(!matches!(came, Outcome::Aborted(_)), "{name}: {came:?}");
            names.push(name);
        }
    }
    let big = WriteBatch::new().put("big", vec![b'b'; 1 << 20]);
    let _put = replica.propose(Command::Kv(big)).await.unwrap();
    let _last = (round(), round());

    let mut out = Vec::new();
    entries(archive, Telling::Each, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(names.iter().all(|name| out.contains(name)), "{out}");
    assert!(out.contains("images compared: 1"), "{out}");
}

//= docs/backup.md#try-a-new-release-on-the-archive
//# It ends with an error that names the first step that differs.
#[test]
fn the_first_entry_that_comes_to_something_else_is_told() {
    let mut alike = Course::default();
    for index in 3..6 {
        alike.entry(index, Likeness::Alike);
    }
    let mut other = Course::default();
    for (index, likeness) in [
        (3, Likeness::Untold),
        (4, Likeness::Alike),
        (5, Likeness::Untold),
        (6, Likeness::Astray),
        (7, Likeness::Alike),
        (8, Likeness::Astray),
    ] {
        other.entry(index, likeness);
    }
    assert_eq!((other.played, other.shown), (6, 1), "none after it counts");
    let all = [(ShardId::new(1), alike)];
    assert!(astray(BTreeMap::from(all)).is_ok());
    let told = astray(BTreeMap::from([(ShardId::new(2), other)]));
    let is_told = matches!(
        told,
        Err(Unplayed::Astray {
            at: 6,
            alike: 4,
            ..
        })
    );
    assert!(is_told, "{told:?}");
}
