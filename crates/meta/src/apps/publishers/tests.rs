use futures_util::FutureExt as _;
use oleaph_consensus::{NodeId, Replicated as _};
use oleaph_crypto::{KeyPurpose, NodeSecret, VerifyingKey};
use oleaph_jobs::{Grant, Issuer, Source};
use oleaph_storage::{Install, WriteBatch};
use proptest::prelude::*;

use super::*;
use crate::alone::Alone;
use crate::registry::space_key as named;
use crate::{
    Answer, Assurance, Call, Controlling, Enrolled, Installing, Space, SpaceName, answer_client,
    control, enrol, install,
};

pub(crate) fn enrolments() -> impl Strategy<Value = Enrolment> {
    let grants = prop_oneof![
        Just(Grant::PullRequests),
        ".{1,8}".prop_map(|branch| Grant::Live(Source::Branch(branch))),
    ];
    let names = ("[a-z]{1,8}", proptest::option::of("[a-z.]{3,8}"));
    (names, any::<(u64, u64)>(), ".{1,8}", grants).prop_map(
        |((app, bucket), (repository, owner), workflow, grant)| {
            let publisher = Publisher::new(Issuer::github(), repository, owner, workflow, grant);
            let enrolment = Enrolment::new(app.parse().unwrap(), publisher.unwrap());
            match bucket.and_then(|bucket| bucket.parse().ok()) {
                Some(bucket) => enrolment.with_files(bucket),
                None => enrolment,
            }
        },
    )
}

fn ids() -> impl Strategy<Value = PublisherId> {
    any::<[u8; 16]>().prop_map(PublisherId::new)
}

pub(crate) fn publishers() -> impl Strategy<Value = Publishers> {
    proptest::collection::btree_map(ids(), enrolments(), 0..4).prop_map(Publishers)
}

pub(crate) fn enrollings() -> impl Strategy<Value = Enrolling> {
    prop_oneof![
        Just(Enrolling::List),
        (ids(), enrolments()).prop_map(|(id, enrolment)| Enrolling::Add(id, enrolment)),
        ids().prop_map(Enrolling::Remove),
    ]
}

proptest! {
    #[test]
    fn publishers_read_as_they_are_written(publishers in publishers(), enrolling in enrollings()) {
        prop_assert_eq!(publishers.to_string().parse(), Ok(publishers));
        prop_assert_eq!(enrolling.to_string().parse(), Ok(enrolling));
    }
}

const PUBLISHER: &str = "github https://token.actions.githubusercontent.com 1 2 a.yml live tags";

#[test]
fn a_publisher_has_a_bucket_for_the_files_or_none() {
    let read = |app: &str| format!("{app} {PUBLISHER}").parse::<Enrolment>().unwrap();
    assert_eq!(read("shop").bucket(), None);
    let site = read("shop bucket:site");
    assert_eq!(site.bucket(), Some(&"site".parse().unwrap()));
    assert_eq!(site, read("shop").with_files("site".parse().unwrap()));
}

#[test]
fn what_says_nothing_of_publishers_does_not_read() {
    let id = "0".repeat(32);
    for wrong in [
        "",
        "lists",
        "remove",
        "remove 0",
        "add shop",
        &format!("add {id} shop"),
        &format!("add {id} shop bucket:site"),
        &format!("add {id} shop bucket:S {PUBLISHER}"),
        &format!("add {id} shop bucket: {PUBLISHER}"),
    ] {
        assert_eq!(wrong.parse::<Enrolling>(), Err(BadEnrolment), "{wrong}");
    }
}

fn name(name: &str) -> SpaceName {
    name.parse().unwrap()
}

fn id(seed: u8) -> PublisherId {
    PublisherId::new([seed; 16])
}

/// The jobs of the repository `repository`, for `app`.
fn enrolment(app: &str, repository: u64) -> Enrolment {
    let grant = Grant::Live(Source::Branch("main".to_owned()));
    let publisher = Publisher::new(Issuer::github(), repository, 1, "a.yml".to_owned(), grant);
    Enrolment::new(app.parse().unwrap(), publisher.unwrap())
}

/// The meta shard with a space `ledger` its committee keeps, `games`, whose
/// number follows the default one's, and the default one.
fn meta() -> Alone {
    let others = [
        ("ledger", SpaceId::new(7), Assurance::Bft),
        ("games", GAMES, Assurance::Cft),
    ];
    let held = others
        .into_iter()
        .fold(WriteBatch::new(), |held, (called, id, assurance)| {
            let mut record = Vec::new();
            Space::new(id, assurance).encode(&mut record).unwrap();
            held.put(named(&name(called)), record)
        });
    Alone::holding(held)
}

const GAMES: SpaceId = SpaceId::new(1);

fn enrols(meta: &Alone, within: &str, enrolling: &Enrolling) -> Enrolled {
    let enrolled = enrol(meta, &name(within), enrolling).now_or_never();
    enrolled.unwrap().unwrap()
}

/// The numbers and apps of the publishers of the space called `within`.
fn listed(meta: &Alone, within: &str) -> Vec<(PublisherId, String)> {
    let Enrolled::Enrolled(space, publishers) = enrols(meta, within, &Enrolling::List) else {
        panic!("{within} has publishers");
    };
    let local = meta.read(|state| Publishers::read(state.kv(), space.id()));
    let local = local.now_or_never().unwrap().unwrap().unwrap();
    assert_eq!(local, publishers, "a replica reads as the leader does");
    let listed = publishers.iter();
    listed
        .map(|(id, enrolment)| (id, enrolment.app().to_string()))
        .collect()
}

#[test]
fn a_space_has_the_publishers_enrolled_in_it() {
    let meta = meta();
    assert_eq!(listed(&meta, "default"), [], "none at first");
    // The largest number there is, which ends the keys of its space.
    let (first, last) = (id(0), id(u8::MAX));
    let shop = Enrolling::Add(last, enrolment("shop", 1));
    for _twice in 0..2 {
        assert!(matches!(
            enrols(&meta, "default", &shop),
            Enrolled::Enrolled(space, publishers)
                if space == Space::founding() && publishers.iter().count() == 1
        ));
    }
    for (within, app) in [("default", "blog"), ("games", "chess")] {
        let adds = Enrolling::Add(first, enrolment(app, 2));
        drop(enrols(&meta, within, &adds));
    }
    let both = [(first, "blog".to_owned()), (last, "shop".to_owned())];
    assert_eq!(listed(&meta, "default"), both);
    assert_eq!(listed(&meta, "games"), [(first, "chess".to_owned())]);

    let other = Enrolling::Add(last, enrolment("shop", 2));
    assert_eq!(
        enrols(&meta, "default", &other),
        Enrolled::Taken(Space::founding()),
        "the number is another's"
    );
    for _twice in 0..2 {
        drop(enrols(&meta, "default", &Enrolling::Remove(first)));
        assert_eq!(listed(&meta, "default"), both[1..]);
    }
    assert_eq!(listed(&meta, "games").len(), 1, "a space's own");
}

//= docs/apps.md#let-a-ci-service-publish-an-app
//# Uninstalling an app removes its publishers.
#[test]
fn an_app_that_is_uninstalled_loses_its_publishers() {
    let meta = meta();
    for (seed, within, app) in [
        (1, "default", "shop"),
        (2, "default", "blog"),
        (3, "default", "shop"),
        (4, "games", "shop"),
    ] {
        let adds = Enrolling::Add(id(seed), enrolment(app, 1));
        drop(enrols(&meta, within, &adds));
    }
    let removal = Install::Removal("shop".parse().unwrap());
    let removed = install(&meta, &name("default"), &removal).now_or_never();
    assert!(matches!(removed, Some(Ok(Installing::Installed(_)))));
    assert_eq!(listed(&meta, "default"), [(id(2), "blog".to_owned())]);
    assert_eq!(listed(&meta, "games").len(), 1, "another space's app");
}

#[test]
fn a_committee_and_a_space_that_is_not_have_no_publishers_here() {
    let meta = meta();
    assert!(matches!(
        enrols(&meta, "ledger", &Enrolling::List),
        Enrolled::Unrecorded(space) if space.id() == SpaceId::new(7)
    ));
    assert_eq!(
        enrols(&meta, "nowhere", &Enrolling::List),
        Enrolled::Unknown(name("nowhere"))
    );
}

fn key(seed: u8) -> VerifyingKey {
    NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Transport)
}

#[test]
fn a_controller_enrols_and_a_stranger_does_not_even_read() {
    let meta = meta();
    let them = key(1).to_string().parse().unwrap();
    let controlled = control(&meta, &name("default"), &them).now_or_never();
    assert!(matches!(controlled, Some(Ok(Controlling::Controlled(..)))));
    let asks = |seed, enrolling: &Enrolling| {
        let call = Call::Enrol(name("default"), enrolling.clone());
        answer_client(&meta, &call, &key(seed))
            .now_or_never()
            .unwrap()
    };
    let adds = Enrolling::Add(id(1), enrolment("shop", 1));
    for enrolling in [&adds, &Enrolling::List, &Enrolling::Remove(id(1))] {
        assert_eq!(
            asks(2, enrolling),
            Some(Answer::Enrolled(Enrolled::Uncontrolled(Space::founding())))
        );
    }
    assert_eq!(listed(&meta, "default"), [], "nothing changed");
    assert!(matches!(
        asks(1, &adds),
        Some(Answer::Enrolled(Enrolled::Enrolled(..)))
    ));
    assert_eq!(listed(&meta, "default").len(), 1);
}

/// The leader of the meta shard, which a controller of key 1 asks.
struct Leader(Alone);

impl crate::Ask for Leader {
    async fn ask(&self, _: NodeId, _: &oleaph_consensus::Peer, call: &Call) -> io::Result<Answer> {
        let answer = answer_client(&self.0, call, &key(1)).await;
        answer.ok_or_else(|| io::Error::other("not a client's to ask"))
    }
}

#[test]
fn a_controller_enrols_from_afar() {
    let leader = Leader(meta());
    let them = key(1).to_string().parse().unwrap();
    drop(control(&leader.0, &name("default"), &them).now_or_never());
    let at = oleaph_consensus::Peer::new(([127, 0, 0, 1], 7000).into(), key(9));
    let nodes = BTreeMap::from([(NodeId::new(1), at)]);
    let adds = Enrolling::Add(id(1), enrolment("shop", 1));
    let enrolled = crate::Outside::new(&nodes, &leader)
        .enrol(name("default"), adds)
        .now_or_never();
    assert!(matches!(enrolled, Some(Ok(Enrolled::Enrolled(..)))));
    assert_eq!(listed(&leader.0, "default").len(), 1);
}
