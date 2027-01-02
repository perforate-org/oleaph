use crate::nodes::levels::tests::headings;
use std::collections::{BTreeMap, BTreeSet};

use futures_util::FutureExt as _;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_data::Format;
use oleaph_shard::ShardId;
use proptest::prelude::*;

use oleaph_shard::SpaceId;

use super::{Answer, Ask, Call, Chartered, Creation, HOPS, Meta, Peer, follow, io};
use oleaph_storage::{AppName, Digest, Install, Packed, ParcelDigest, Span, Spent, Writers};

use crate::SpaceName;
use crate::alone::Alone;
use crate::apps::data::starting::{Came, Progress, Started};
use crate::apps::rollouts::{Rolling, Steering};
use crate::apps::{Day, Spending};

use oleaph_jobs::PublisherId;

use crate::apps::Installing;
use crate::apps::controllers::{Controllers, Controlling};
use crate::apps::publications::tests::publications;
use crate::apps::publications::{Published, Standing};
use crate::apps::publishers::Enrolled;
use crate::moving::operator::tests::{operator, signer};
use crate::moving::operator::{Handover, Operating, Unhanded};
use crate::moving::tests::stages;
use crate::moving::{
    Advance, Advanced, Destination, Flushed, Mark, Medium, Move, Moves, Note, Noted, Order,
    Ordered, Unordered,
};
use crate::nodes::announcement::tests::announcements;
use crate::nodes::gateways::tests::gateways;
use crate::nodes::placement::Reported;
use crate::nodes::placement::tests::{placements, shards};
use crate::registry::Registry;
use crate::remote::client::{Created, Keeping, Mixing};
use crate::space::durability::tests::durabilities;
use crate::space::mix::tests::mixes;
use crate::space::signing::Protecting;
use crate::space::signing::tests::protections;
use crate::space::tests::{names, spaces};

/// A registry of `placements`, one per shard but the meta shard, and
/// `next`.
fn registry(
    next: u64,
    placements: Vec<crate::Placement>,
    gateways: Vec<crate::Gateway>,
) -> Registry {
    let by_id: BTreeMap<_, _> = placements
        .into_iter()
        .filter(|placement| placement.id() != ShardId::META)
        .map(|placement| (placement.id(), placement))
        .collect();
    let by_node: BTreeMap<_, _> = gateways
        .into_iter()
        .map(|gateway| (gateway.node(), gateway))
        .collect();
    let mut out = next.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(by_id.len()).unwrap().to_le_bytes());
    for placement in by_id.values() {
        let mut encoded = Vec::new();
        placement.encode(&mut encoded).unwrap();
        put_bytes(&mut out, &encoded).unwrap();
    }
    // No spaces, mixes, durabilities, signers, apps, guarded
    // spaces, fuels, fuels of reads, heaps, bodies, destinations, sign-ins,
    // searchable spaces, ones that keep changes, grants, spending, stand-ins, revisions, configs, setups that failed, or changes
    // of data.
    out.extend_from_slice(&[0; 92]);
    out.extend_from_slice(&u32::try_from(by_node.len()).unwrap().to_le_bytes());
    for gateway in by_node.values() {
        gateway.encode(&mut out).unwrap();
    }
    // No judges, no keepers, no layout ever, nobody away, and no levels.
    out.extend_from_slice(&[0; 27]);
    Registry::decode(&mut Reader::new(&out)).unwrap()
}

fn creations() -> impl Strategy<Value = Creation> {
    (
        names(),
        proptest::collection::btree_set(any::<u64>(), 0..4),
        any::<u64>(),
    )
        .prop_map(|(name, replicas, membership)| {
            let replicas = replicas.into_iter().map(NodeId::new).collect();
            Creation::new(name, replicas, membership)
        })
}

fn charters() -> impl Strategy<Value = Chartered> {
    (
        names(),
        any::<u32>(),
        any::<u64>(),
        proptest::collection::btree_set(any::<u64>(), 0..4),
    )
        .prop_map(|(name, space, shard, members)| {
            let members = members.into_iter().map(NodeId::new).collect();
            Chartered::new(name, SpaceId::new(space), ShardId::new(shard), members)
        })
}

fn installs() -> impl Strategy<Value = Install> {
    let app = || "[a-z]{1,8}".prop_map(|name| name.parse::<AppName>().expect("a name"));
    prop_oneof![
        (app(), proptest::collection::vec(any::<u8>(), 0..8))
            .prop_map(|(app, body)| Install::App { app, body }),
        app().prop_map(Install::Removal),
        Just(Install::Writers(Writers::Apps)),
        Just(Install::Writers(Writers::Anyone)),
    ]
}

fn starts() -> impl Strategy<Value = Started> {
    let came = prop_oneof![Just(Came::Up), ".{0,9}".prop_map(Came::Failed)];
    (any::<u32>(), "[a-z]{1,8}", any::<u64>(), came).prop_map(|(space, app, number, came)| {
        Started::new((SpaceId::new(space), app.parse().unwrap()), number, came)
    })
}

fn spendings() -> impl Strategy<Value = Spending> {
    (
        any::<u32>(),
        any::<u64>(),
        any::<u64>(),
        proptest::collection::vec(("[a-z]{1,8}", any::<u64>(), any::<u64>()), 0..4),
    )
        .prop_map(|(space, shard, day, apps)| {
            let apps = apps
                .into_iter()
                .map(|(name, fuel, stored)| {
                    let app = name.parse::<AppName>().expect("a name");
                    (app, Spent::new(fuel, stored))
                })
                .collect::<Vec<_>>();
            Spending::new(
                (SpaceId::new(space), ShardId::new(shard)),
                Day::new(day),
                apps,
            )
        })
}

fn controllers() -> impl Strategy<Value = Controllers> {
    proptest::collection::vec(any::<u8>(), 0..3).prop_map(|seeds| {
        let keys: Vec<String> = seeds
            .into_iter()
            .map(|seed| {
                oleaph_crypto::NodeSecret::from_seed([seed; 32])
                    .public_key(oleaph_crypto::KeyPurpose::Transport)
                    .to_string()
            })
            .collect();
        keys.join(" ").parse().unwrap_or_default()
    })
}

fn calls() -> impl Strategy<Value = Call> {
    prop_oneof![
        Just(Call::Allocate),
        Just(Call::Registry),
        placements().prop_map(Call::Report),
        creations().prop_map(Call::Create),
        charters().prop_map(Call::Charter),
        (names(), names()).prop_map(|(one, other)| Call::Mix(one, other)),
        (names(), durabilities()).prop_map(|(name, durability)| Call::Keep(name, durability)),
        (names(), protections()).prop_map(|(name, protection)| Call::Protect(name, protection)),
        (names(), installs()).prop_map(|(name, install)| Call::Install(name, install)),
        (names(), crate::apps::bodies::tests::consignments())
            .prop_map(|(name, sent)| Call::Deliver(name, sent)),
        (names(), any::<[u8; 32]>())
            .prop_map(|(name, seed)| Call::Part(name, Digest::component(&seed))),
        (names(), controllers()).prop_map(|(name, them)| Call::Control(name, them)),
        names().prop_map(Call::Controllers),
        (names(), crate::apps::publishers::tests::enrollings())
            .prop_map(|(name, enrolling)| Call::Enrol(name, enrolling)),
        (names(), publications()).prop_map(|(name, sent)| Call::Publish(name, sent)),
        (
            names(),
            "[a-z]{1,8}",
            crate::apps::rollouts::tests::steerings()
        )
            .prop_map(|(name, app, steering)| {
                Call::Steer(name, app.parse().unwrap(), steering)
            }),
        (names(), any::<[u8; 16]>())
            .prop_map(|(name, id)| Call::Standing(name, PublisherId::new(id))),
        (names(), "[a-z]{1,8}").prop_map(|(name, app)| Call::History(name, app.parse().unwrap())),
        (any::<u8>(), any::<u64>()).prop_map(|(seed, serial)| {
            Call::Operate(Handover::sign(operator(seed, serial), &signer(seed)))
        }),
        orders().prop_map(Call::Order),
        Just(Call::Moves),
        announcements().prop_map(Call::Announce),
        headings().prop_map(Call::Head),
        spendings().prop_map(Call::Spend),
        starts().prop_map(Call::Started),
        crate::apps::data::tests::reports().prop_map(Call::Looked),
        (names(), "[a-z]{1,8}").prop_map(|(name, app)| Call::Migration(name, app.parse().unwrap())),
        (names(), "[a-z]{1,8}").prop_map(|(name, app)| Call::Progress(name, app.parse().unwrap())),
        crate::apps::rollouts::tests::sightings().prop_map(Call::Sight),
        (any::<u64>(), stages())
            .prop_map(|(serial, stage)| Call::Advance(Advance::new(serial, stage))),
        (
            any::<u64>(),
            proptest::collection::btree_set(proptest::collection::vec(any::<u8>(), 0..4), 0..4)
        )
            .prop_map(|(serial, lasts)| {
                let marks = lasts
                    .into_iter()
                    .map(|last| Mark::new(last, ParcelDigest::new([3; 32])))
                    .collect();
                Call::Note(Note::new(serial, Flushed::default().following(marks)))
            }),
    ]
}

/// What became of an install.
fn installings() -> impl Strategy<Value = Installing> {
    prop_oneof![
        spaces().prop_map(Installing::Installed),
        spaces().prop_map(Installing::Uninstalled),
        names().prop_map(Installing::Unknown),
        spaces().prop_map(Installing::Uncontrolled),
        spaces().prop_map(Installing::Reserved),
        spaces().prop_map(Installing::Led),
        spaces().prop_map(Installing::Unkept),
        spaces().prop_map(Installing::Lent),
        crate::apps::bodies::tests::lacked().prop_map(Installing::Lacking),
        (spaces(), any::<u32>())
            .prop_map(|(space, format)| Installing::Returning(space, Format::new(format))),
        (spaces(), crate::apps::data::tests::misfits())
            .prop_map(|(space, why)| Installing::Misfit(space, why)),
        (spaces(), ".{0,8}").prop_map(|(space, says)| Installing::Unadmitted(
            space,
            oleaph_storage::Unadmitted::Unfit(says)
        )),
        spaces().prop_map(|space| Installing::Unadmitted(
            space,
            oleaph_storage::Unadmitted::Uninterpreted
        )),
    ]
}

fn answers() -> impl Strategy<Value = Answer> {
    prop_oneof![
        any::<u64>().prop_map(|id| Answer::Allocated(ShardId::new(id))),
        Just(Answer::Reported(Reported::Recorded)),
        Just(Answer::Reported(Reported::Stale)),
        (
            any::<u64>(),
            proptest::collection::vec(placements(), 0..3),
            proptest::collection::vec(gateways(), 0..3)
        )
            .prop_map(|(next, placements, gateways)| {
                Answer::Registry(registry(next, placements, gateways))
            }),
        proptest::option::of(any::<u64>())
            .prop_map(|leader| Answer::NotLeader(leader.map(NodeId::new))),
        ".{0,8}".prop_map(Answer::Failed),
        shards().prop_map(|shard| Answer::Created(Created::Founded(shard))),
        spaces().prop_map(|space| Answer::Created(Created::Taken(space))),
        Just(Answer::Created(Created::Spent)),
        mixes().prop_map(|mix| Answer::Mixing(Mixing::Allowed(mix))),
        Just(Answer::Mixing(Mixing::Alike)),
        names().prop_map(|name| Answer::Mixing(Mixing::Unknown(name))),
        (spaces(), durabilities())
            .prop_map(|(space, durability)| { Answer::Keeping(Keeping::Kept(space, durability)) }),
        spaces().prop_map(|space| Answer::Keeping(Keeping::Unkept(space))),
        names().prop_map(|name| Answer::Keeping(Keeping::Unknown(name))),
        (spaces(), protections()).prop_map(|(space, protection)| {
            Answer::Protecting(Protecting::Protected(space, protection))
        }),
        spaces().prop_map(|space| Answer::Protecting(Protecting::Unprotected(space))),
        names().prop_map(|name| Answer::Protecting(Protecting::Unknown(name))),
        installings().prop_map(Answer::Installing),
        Just(Answer::Parted(None)),
        proptest::collection::vec(any::<u8>(), 0..8)
            .prop_map(|part| Answer::Parted(Some(Packed::kept(&part)))),
        (spaces(), controllers()).prop_map(|(space, them)| {
            Answer::Controlling(Controlling::Controlled(space, them))
        }),
        spaces().prop_map(|space| Answer::Controlling(Controlling::Chartered(space))),
        names().prop_map(|name| Answer::Controlling(Controlling::Unknown(name))),
        (spaces(), crate::apps::publishers::tests::publishers())
            .prop_map(|(space, them)| Answer::Enrolled(Enrolled::Enrolled(space, them))),
        spaces().prop_map(|space| Answer::Enrolled(Enrolled::Taken(space))),
        spaces().prop_map(|space| {
            Answer::Published(Published::Installing(Installing::Installed(space)))
        }),
        Just(Answer::Published(Published::Struck)),
        Just(Answer::Published(Published::Expired)),
        any::<u64>().prop_map(|turn| Answer::Published(Published::Overtaken(turn))),
        Just(Answer::Standing(None)),
        proptest::option::of(crate::apps::history::tests::histories()).prop_map(Answer::History),
        prop_oneof![
            Just(Progress::Absent),
            Just(Progress::Starting),
            Just(Progress::Running),
            ".{0,8}".prop_map(Progress::Failed),
        ]
        .prop_map(Answer::Progress),
        crate::apps::rollouts::tests::rollings(spaces(), names()).prop_map(Answer::Rolling),
        proptest::option::of(crate::apps::data::tests::migrations()).prop_map(Answer::Migration),
        (crate::apps::publishers::tests::enrolments(), any::<u64>())
            .prop_map(|(of, turn)| Standing::new(of, turn))
            .prop_flat_map(|standing| {
                let digest = any::<[u8; 8]>().prop_map(|body| Digest::component(&body));
                prop_oneof![
                    Just(standing.clone()),
                    digest.prop_map(move |digest| standing.clone().towards(digest)),
                ]
            })
            .prop_map(|standing| Answer::Standing(Some(standing))),
        spaces().prop_map(|space| Answer::Enrolled(Enrolled::Uncontrolled(space))),
        spaces().prop_map(|space| Answer::Enrolled(Enrolled::Unrecorded(space))),
        names().prop_map(|name| Answer::Enrolled(Enrolled::Unknown(name))),
        Just(Answer::Operating(Operating::Handed)),
        Just(Answer::Operating(Operating::Unhanded(Unhanded::Forged))),
        any::<u64>()
            .prop_map(|serial| Answer::Operating(Operating::Unhanded(Unhanded::Stale(serial)))),
        any::<u64>().prop_map(|serial| Answer::Ordered(Ordered::Recorded(serial))),
        Just(Answer::Ordered(Ordered::Unordered(Unordered::Forged))),
        Just(Answer::Ordered(Ordered::Unordered(Unordered::Unoperated))),
        any::<u64>().prop_map(|next| Answer::Ordered(Ordered::Unordered(Unordered::Stale(next)))),
        names().prop_map(|name| Answer::Ordered(Ordered::Unknown(name))),
        spaces().prop_map(|space| Answer::Ordered(Ordered::Unmovable(space))),
        spaces().prop_map(|space| Answer::Ordered(Ordered::Unfit(space))),
        spaces().prop_map(|space| Answer::Ordered(Ordered::Untrusting(space))),
        Just(Answer::Ordered(Ordered::Looped)),
        Just(Answer::Moves(Moves::default())),
        Just(Answer::Advanced(Advanced::Recorded)),
        any::<u64>().prop_map(|serial| Answer::Advanced(Advanced::Unknown(serial))),
        stages().prop_map(|stage| Answer::Advanced(Advanced::Settled(stage))),
        Just(Answer::Noted(Noted::Recorded)),
        any::<u64>().prop_map(|serial| Answer::Noted(Noted::Unknown(serial))),
        any::<u64>().prop_map(|round| Answer::Noted(Noted::Behind(round))),
    ]
}

/// Orders of a move to pages, signed by a key of their own.
fn orders() -> impl Strategy<Value = Order> {
    (any::<u8>(), any::<u64>(), names()).prop_map(|(seed, serial, name)| {
        let given = Move::new(serial, name, Span::FULL, Destination::Medium(Medium::Pages));
        Order::sign(given, &signer(seed))
    })
}

/// Runs [`follow`] from `leader` against nodes that answer as
/// `answers` says, and returns the answer and the nodes asked in turn.
fn followed(leader: Option<u64>, answers: impl Fn(NodeId) -> Answer) -> (Answer, Vec<u64>) {
    let mut asked = Vec::new();
    let answer = follow(leader.map(NodeId::new), |node| {
        asked.push(node.get());
        std::future::ready(Ok(answers(node)))
    })
    .now_or_never()
    .unwrap()
    .unwrap();
    (answer, asked)
}

#[test]
fn calls_follow_the_leader_each_node_names() {
    let (answer, asked) = followed(Some(1), |node| match node.get() {
        3 => Answer::Allocated(ShardId::new(7)),
        other => Answer::NotLeader(Some(NodeId::new(other.saturating_add(1)))),
    });
    assert_eq!(
        answer,
        Answer::Allocated(ShardId::new(7)),
        "the leader answers"
    );
    assert_eq!(asked, [1, 2, 3], "each hint followed");
}

#[test]
fn calls_stop_where_no_leader_is_known() {
    let none = Answer::NotLeader(None);
    assert_eq!(
        followed(None, |_| Answer::Allocated(ShardId::new(7))),
        (none.clone(), vec![]),
        "no one to ask"
    );
    assert_eq!(
        followed(Some(1), |_| Answer::NotLeader(None)),
        (none, vec![1]),
        "no one named"
    );
    assert_eq!(
        followed(Some(1), |node| Answer::NotLeader(Some(node))),
        (Answer::NotLeader(Some(NodeId::new(1))), vec![1]),
        "names itself, and is not asked again"
    );
    let (_, asked) = followed(Some(1), |node| {
        Answer::NotLeader(Some(NodeId::new(node.get().saturating_add(1))))
    });
    assert_eq!(asked.len(), HOPS, "at most {HOPS} asks");
}

#[test]
fn a_version_installed_by_calls_goes_over_the_one_before() {
    let meta = Alone::empty();
    let name = SpaceName::default_name();
    let ask = |call: Call| {
        let meta = &meta;
        async move { Ok(super::answer(meta, &call).await) }
    };
    // It packs badly, so that one over it is worth it.
    let mut state = 1_u32;
    let mut body: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    })
    .take(1_000)
    .collect();
    let first = Digest::component(&body);
    for base in [None, Some(first)] {
        let version = Install::App {
            app: "shop".parse().unwrap(),
            body: body.clone(),
        };
        let ended = super::install_by(name.clone(), version, ask).now_or_never();
        assert!(matches!(ended, Some(Ok(Installing::Installed(_)))));
        let part = Call::Part(name.clone(), Digest::component(&body));
        let part = ask(part).now_or_never().unwrap().and_then(super::parted);
        assert_eq!(part.unwrap().unwrap().base(), base);
        body[0] ^= 1;
    }
}

/// No other node, for a replica that leads.
struct Nobody;

impl Ask for Nobody {
    async fn ask(&self, node: NodeId, _peer: &Peer, _call: &Call) -> io::Result<Answer> {
        Err(io::Error::other(format!("there is no {node}")))
    }
}

#[test]
fn what_is_asked_of_an_app_is_told_as_the_leader_tells_it() {
    let alone = Alone::empty();
    let meta = Meta::new(&alone, &Nobody);
    let name = SpaceName::default_name;
    let shop = || "shop".parse::<AppName>().unwrap();
    let history = || {
        let told = meta.history(name(), shop()).now_or_never();
        told.unwrap().unwrap().unwrap()
    };
    assert_eq!(history().iter().count(), 0, "none was installed");
    let install = Install::App {
        app: shop(),
        body: b"one".to_vec(),
    };
    let installed = meta.install(name(), install).now_or_never();
    assert!(matches!(installed, Some(Ok(Installing::Installed(_)))));
    assert_eq!(history().iter().count(), 1);
    let steered = meta.steer(name(), shop(), Steering::Tell).now_or_never();
    assert!(matches!(steered, Some(Ok(Rolling::Settled(..)))));
}

#[test]
fn a_part_is_there_or_not() {
    assert_eq!(Answer::decode(&[17, 0]), Ok(Answer::Parted(None)));
    assert_eq!(Answer::decode(&[17, 2]), Err(DecodeError::Tag(2)));
    assert_eq!(
        Answer::decode(&[21, 2]),
        Err(DecodeError::Tag(2)),
        "history"
    );
}

#[test]
fn unknown_tags_and_a_registry_out_of_order_are_rejected() {
    assert_eq!(Call::decode(&[32]), Err(DecodeError::Tag(32)), "call");
    assert_eq!(
        Call::decode(&[7, 1, 0, 0, 0, b'a', 4]),
        Err(DecodeError::Tag(4)),
        "durability"
    );
    assert_eq!(Answer::decode(&[25]), Err(DecodeError::Tag(25)), "answer");
    assert_eq!(
        Answer::decode(&[15, 13]),
        Err(DecodeError::Tag(13)),
        "installing"
    );
    assert_eq!(
        Answer::decode(&[16, 4]),
        Err(DecodeError::Tag(4)),
        "controlling"
    );
    assert_eq!(
        Call::decode(&[17, 1, 0, 0, 0, b'a', 1, 0, 0, 0, b'k']),
        Err(DecodeError::Invalid),
        "no controller's key"
    );
    assert_eq!(Answer::decode(&[13, 4]), Err(DecodeError::Tag(4)), "noted");
    assert_eq!(
        Call::decode(&[11, 0, 0, 0, 0, 0, 0, 0, 0, 4]),
        Err(DecodeError::Tag(4)),
        "stage"
    );
    assert_eq!(
        Answer::decode(&[12, 4]),
        Err(DecodeError::Tag(4)),
        "advanced"
    );
    assert_eq!(
        Answer::decode(&[9, 9]),
        Err(DecodeError::Tag(9)),
        "operating"
    );
    assert_eq!(
        Answer::decode(&[10, 10]),
        Err(DecodeError::Tag(10)),
        "ordered"
    );
    assert_eq!(
        Answer::decode(&[2, 9]),
        Err(DecodeError::Tag(9)),
        "reported"
    );
    assert_eq!(Answer::decode(&[4, 9]), Err(DecodeError::Tag(9)), "leader");
    assert_eq!(Answer::decode(&[6, 9]), Err(DecodeError::Tag(9)), "created");
    assert_eq!(Answer::decode(&[7, 9]), Err(DecodeError::Tag(9)), "mixing");
    assert_eq!(Answer::decode(&[8, 9]), Err(DecodeError::Tag(9)), "keeping");
    let mut twice = vec![4, 1, 0, 0, 0, b'a'];
    twice.extend_from_slice(&0_u64.to_le_bytes());
    twice.extend_from_slice(&2_u32.to_le_bytes());
    twice.extend_from_slice(&[7_u64.to_le_bytes(), 7_u64.to_le_bytes()].concat());
    assert_eq!(
        Call::decode(&twice),
        Err(DecodeError::Invalid),
        "a replica twice"
    );
    assert_eq!(
        Answer::decode(&[5, 1, 0, 0, 0, 0xFF]),
        Err(DecodeError::Invalid),
        "not utf-8"
    );
    assert_eq!(Call::decode(&[1, 0]), Err(DecodeError::Trailing), "call");
    let Answer::Registry(registry) = Answer::decode(&{
        let mut out = vec![3];
        registry(5, Vec::new(), Vec::new())
            .encode(&mut out)
            .unwrap();
        out
    })
    .unwrap() else {
        panic!("a registry");
    };
    assert_eq!(registry.next(), ShardId::new(5), "next");
    let mut placement = Vec::new();
    crate::Placement::new(oleaph_shard::Shard::first(), BTreeSet::new(), 0)
        .encode(&mut placement)
        .unwrap();
    let mut out = 5_u64.to_le_bytes().to_vec();
    out.extend_from_slice(&2_u32.to_le_bytes());
    for _ in 0..2 {
        put_bytes(&mut out, &placement).unwrap();
    }
    out.extend_from_slice(
        &[
            0_u32.to_le_bytes(),
            0_u32.to_le_bytes(),
            0_u32.to_le_bytes(),
        ]
        .concat(),
    );
    assert_eq!(
        Registry::decode(&mut Reader::new(&out)),
        Err(DecodeError::Invalid),
        "the same shard twice"
    );
}

proptest! {
    #[test]
    fn calls_roundtrip(call in calls()) {
        prop_assert_eq!(Call::decode(&call.encode().unwrap()), Ok(call));
    }

    #[test]
    fn answers_roundtrip(answer in answers()) {
        prop_assert_eq!(Answer::decode(&answer.encode().unwrap()), Ok(answer));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..48)) {
        drop(Call::decode(&bytes));
        drop(Answer::decode(&bytes));
    }
}
