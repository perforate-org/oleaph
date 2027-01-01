use std::collections::BTreeMap;
use std::io;

use futures_util::FutureExt as _;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Algorithm, NodeSecret, ResistantKey, SigningKey, VerifyingKey};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Digest, Fuel, Grants, Install, Reads, WriteBatch, Writers};

use super::{BadControllers, Controllers};
use crate::alone::Alone;
use crate::registry::space_key;
use crate::{
    Answer, Ask, Assurance, Call, Controlling, Installing, MetaError, Outside, Progress, Space,
    SpaceName, answer_client, control, controllers,
};

fn key(seed: u8) -> ResistantKey {
    NodeSecret::from_seed([seed; 32]).transport_key()
}

#[test]
fn controllers_read_as_they_are_written() {
    for controllers in [
        Controllers::NONE,
        Controllers(vec![key(1)]),
        Controllers(vec![key(1), key(2)]),
    ] {
        assert_eq!(controllers.to_string().parse(), Ok(controllers.clone()));
    }
    assert_eq!(Controllers::NONE.to_string(), "none", "no one");
    let classical = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]).verifying_key();
    for wrong in [
        "",
        " ",
        "alice",
        &format!("{} none", key(1)),
        &classical.to_string(),
    ] {
        assert_eq!(wrong.parse::<Controllers>(), Err(BadControllers), "{wrong}");
    }
}

#[test]
fn controllers_list_their_keys_alone() {
    let controllers = Controllers(vec![key(1), key(2)]);
    assert!(controllers.lists(key(2).key()), "one of them");
    assert!(!controllers.lists(key(3).key()), "a stranger");
    assert!(!Controllers::NONE.lists(key(1).key()), "no one is listed");
}

fn name(name: &str) -> SpaceName {
    name.parse().unwrap()
}

/// The meta shard with a space `ledger` its committee keeps, one
/// `games`, which no client controls, and the default one, which the client
/// of key 1 does.
fn controlled() -> Alone {
    let others = [("ledger", 7, Assurance::Bft), ("games", 8, Assurance::Cft)];
    let held = others
        .into_iter()
        .fold(WriteBatch::new(), |held, (called, id, assurance)| {
            let mut record = Vec::new();
            let space = Space::new(SpaceId::new(id), assurance);
            space.encode(&mut record).unwrap();
            held.put(space_key(&name(called)), record)
        });
    let meta = Alone::holding(held);
    let them = Controllers(vec![key(1)]);
    let controlling = control(&meta, &name("default"), &them)
        .now_or_never()
        .unwrap();
    assert_eq!(
        controlling.unwrap(),
        Controlling::Controlled(Space::founding(), them)
    );
    meta
}

/// What `meta` answers the client of `key` that has the space
/// called `within` install `install`.
fn installs(meta: &Alone, key: &VerifyingKey, within: &str, install: Install) -> Installing {
    let call = Call::Install(name(within), install);
    let answer = answer_client(meta, &call, key).now_or_never().unwrap();
    let Some(Answer::Installing(installing)) = answer else {
        panic!("{answer:?}");
    };
    installing
}

//= docs/apps.md#let-one-node-answer-reads
//# A `cft` space has no such choice: the leader of a shard answers its reads
//# alone.
#[test]
fn a_controller_installs_what_guards_no_machine() {
    let meta = controlled();
    let app = || "shop".parse().unwrap();
    let founding = Space::founding();
    let grants = Install::Grants {
        app: app(),
        grants: Grants::NONE,
    };
    for install in [
        Install::Removal(app()),
        Install::Writers(Writers::Apps),
        grants,
    ] {
        assert_eq!(
            installs(&meta, key(1).key(), "default", install.clone()),
            Installing::Installed(founding),
            "{install:?}"
        );
        assert_eq!(
            installs(&meta, key(2).key(), "default", install.clone()),
            Installing::Uncontrolled(founding),
            "a stranger: {install:?}"
        );
    }
    assert_eq!(
        installs(&meta, key(1).key(), "default", Install::Fuel(Fuel::new(1))),
        Installing::Reserved(founding),
        "the operator's to say"
    );
    let reads = || Install::Reads {
        app: app(),
        reads: Reads::OneNode,
    };
    assert_eq!(
        installs(&meta, key(1).key(), "default", reads()),
        Installing::Led(founding),
        "one node answers each read already"
    );
    assert_eq!(
        installs(&meta, key(2).key(), "default", reads()),
        Installing::Uncontrolled(founding)
    );
    assert!(
        matches!(
            installs(&meta, key(1).key(), "games", Install::Removal(app())),
            Installing::Uncontrolled(_)
        ),
        "another's controller"
    );
    let none = control(&meta, &name("default"), &Controllers::NONE)
        .now_or_never()
        .unwrap();
    assert!(none.is_ok(), "no one from now on");
    assert_eq!(
        installs(&meta, key(1).key(), "default", Install::Removal(app())),
        Installing::Uncontrolled(founding),
        "one no more"
    );
}

#[test]
fn a_client_asks_the_meta_shard_nothing_else() {
    let meta = controlled();
    let them = Controllers(vec![key(1), key(2)]);
    for call in [
        Call::Control(name("default"), them),
        Call::Registry,
        Call::Allocate,
    ] {
        let answer = answer_client(&meta, &call, key(1).key()).now_or_never();
        assert_eq!(answer, Some(None), "{call:?}");
    }
}

#[test]
fn a_charter_names_the_controllers_of_a_space_a_committee_keeps() {
    let meta = controlled();
    let them = Controllers(vec![key(1)]);
    let told = control(&meta, &name("ledger"), &them).now_or_never();
    assert!(
        matches!(told, Some(Ok(Controlling::Chartered(_)))),
        "{told:?}"
    );
    let read = controllers(&meta, &name("nowhere")).now_or_never();
    assert!(
        matches!(read, Some(Ok(Controlling::Unknown(_)))),
        "{read:?}"
    );
}

/// What a node a client asks is.
enum Asked {
    /// The meta shard's leader.
    Leader(Box<Alone>),
    /// One that names this leader.
    Follower(u64),
    /// One that holds no replica of the meta shard.
    Bystander,
}

/// The nodes a client of key 1 asks.
struct Nodes(BTreeMap<NodeId, Asked>);

impl Ask for Nodes {
    async fn ask(&self, node: NodeId, _: &Peer, call: &Call) -> io::Result<Answer> {
        match &self.0[&node] {
            Asked::Leader(meta) => Ok(answer_client(meta.as_ref(), call, key(1).key())
                .await
                .expect("a client's to ask")),
            Asked::Follower(leader) => {
                // An app's body would travel for nothing.
                assert!(!matches!(call, Call::Install(..)), "a small question");
                Ok(Answer::NotLeader(Some(NodeId::new(*leader))))
            }
            Asked::Bystander => Ok(Answer::Failed("no replica".to_owned())),
        }
    }
}

/// What comes of a controller having the space called `within`
/// install something through `nodes`, numbered from 1.
fn through(nodes: Vec<Asked>, within: &str) -> crate::Result<Installing> {
    let (at, within) = (
        Peer::new(([127, 0, 0, 1], 7000).into(), key(9)),
        name(within),
    );
    let nodes = Nodes((1..).map(NodeId::new).zip(nodes).collect());
    let known = nodes.0.keys().map(|id| (*id, at.clone())).collect();
    Outside::new(&known, &nodes)
        .install(within, Install::Writers(Writers::Apps))
        .now_or_never()
        .unwrap_or(Err(MetaError::NoLeader))
}

#[test]
fn a_controller_finds_the_leader_before_it_sends_what_to_install() {
    let leader = || Asked::Leader(Box::new(controlled()));
    for nodes in [
        vec![leader()],
        vec![Asked::Bystander, Asked::Follower(3), leader()],
    ] {
        assert!(
            matches!(through(nodes, "default"), Ok(Installing::Installed(_))),
            "led to it"
        );
    }
    assert!(
        matches!(
            through(vec![leader()], "ledger"),
            Ok(Installing::Uninstalled(_))
        ),
        "its committee's"
    );
    assert!(
        matches!(
            through(vec![leader()], "nowhere"),
            Ok(Installing::Unknown(_))
        ),
        "no such space"
    );
    assert!(
        matches!(through(Vec::new(), "default"), Err(MetaError::NoLeader)),
        "no node known"
    );
    assert!(
        matches!(
            through(vec![Asked::Bystander], "default"),
            Err(MetaError::Remote(_))
        ),
        "none that holds it"
    );
}

#[test]
fn an_operator_installs_no_app_here_that_its_committee_is_to_install() {
    let app = Install::App {
        app: "shop".parse().unwrap(),
        body: b"a body".to_vec(),
    };
    let (meta, ledger) = (controlled(), name("ledger"));
    for install in [app, Install::Writers(Writers::Apps)] {
        let installing = crate::install(&meta, &ledger, &install).now_or_never();
        assert!(
            matches!(
                installing,
                Some(Ok(Installing::Uninstalled(space))) if space.id() == SpaceId::new(7)
            ),
            "{install:?}"
        );
    }
}

#[test]
fn only_a_controller_reads_the_parts_of_apps() {
    let meta = controlled();
    let body = b"a body with one part";
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: body.to_vec(),
    };
    let installed = crate::install(&meta, &name("default"), &install).now_or_never();
    assert!(matches!(installed.unwrap(), Ok(Installing::Installed(_))));
    let digest = Digest::component(body);
    let reads = |by: u8, within: &str, part| {
        let call = Call::Part(name(within), part);
        let answer = answer_client(&meta, &call, key(by).key()).now_or_never();
        let Some(Some(Answer::Parted(found))) = answer else {
            panic!("{answer:?}");
        };
        found.map(|packed| packed.unpack().unwrap())
    };
    assert_eq!(reads(1, "default", digest).as_deref(), Some(&body[..]));
    assert_eq!(reads(1, "default", Digest::component(b"none")), None);
    assert_eq!(reads(2, "default", digest), None, "no controller");
    assert_eq!(reads(1, "games", digest), None, "of another space");
    assert_eq!(reads(1, "ledger", digest), None, "a committee's");
}

#[test]
fn only_a_controller_reads_how_far_a_first_install_is() {
    let meta = controlled();
    let app: AppName = "shop".parse().unwrap();
    let reads = |by: u8, within: &str| {
        let call = Call::Progress(name(within), app.clone());
        let answer = answer_client(&meta, &call, key(by).key()).now_or_never();
        let Some(Some(Answer::Progress(found))) = answer else {
            panic!("{answer:?}");
        };
        found
    };
    assert_eq!(reads(1, "default"), Progress::Absent);
    let install = Install::App {
        app: app.clone(),
        body: b"a body".to_vec(),
    };
    let installed = crate::install(&meta, &name("default"), &install).now_or_never();
    assert!(matches!(installed.unwrap(), Ok(Installing::Installed(_))));
    assert_eq!(reads(1, "default"), Progress::Starting);
    assert_eq!(reads(2, "default"), Progress::Absent, "no controller");
    assert_eq!(reads(1, "nowhere"), Progress::Absent, "no such space");
}

#[test]
fn a_controller_finds_the_leader_to_ask_how_far_an_install_is() {
    let at = Peer::new(([127, 0, 0, 1], 7000).into(), key(9));
    let asks = |nodes: Vec<Asked>| {
        let nodes = Nodes((1..).map(NodeId::new).zip(nodes).collect());
        let known = nodes.0.keys().map(|id| (*id, at.clone())).collect();
        Outside::new(&known, &nodes)
            .progress(name("default"), "shop".parse().unwrap())
            .now_or_never()
            .unwrap()
    };
    let leader = Asked::Leader(Box::new(controlled()));
    let nodes = vec![Asked::Bystander, Asked::Follower(3), leader];
    assert!(matches!(asks(nodes), Ok(Progress::Absent)));
    assert!(matches!(asks(Vec::new()), Err(MetaError::NoLeader)));
}
