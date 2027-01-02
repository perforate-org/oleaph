//! That what a call or a reply is encoded as reads back, whatever it is.

use oleaph_storage::Sure as _;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};

use oleaph_changes::History;
use oleaph_consensus::{FastId, GivenUp, NodeId, Peer, Wait, Witnessed};
use oleaph_crypto::NodeSecret;
use oleaph_logs::RequestId;
use oleaph_meta::{Left, Registry};
use oleaph_rollout::{Plan, Rollout, Underway};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Answers, Asking, Chance, Command, Deadline, Destinations, Digest, Draft, Edition,
    Editions, End, KvState, Lifetime, Limit, Method, Moments, Order, Outcome, ParcelDigest, Prefix,
    Quota, Scout, Shown, Span, Unsettled, Version, Window, WriteBatch,
};
use oleaph_turns::Sender;
use oleaph_watches::Footing;
use proptest::prelude::*;

use super::super::DIGESTED;
#[cfg(feature = "bft")]
use super::super::STATUSED;
use super::super::moving::MAX_DIGESTS;
use super::super::{AsOf, Look, Mind, Sight, Swept};
use super::super::{
    Ask, Call, Came, Indexed, Indexing, Place, Progress, Query, Ranked, Ranking, Rehearsal,
    Rehearse, Rehearsed, Reply, Request, Status,
};
use super::super::{Chunk, ChunkName, Part, Proof, Share, Sharing};
use super::super::{Depth, Hit, Search};
use super::super::{Hearing, Noted, Parted, Parting, Publishing, Sought};
use super::super::{Known, Slicing};
use super::{left, neighbors_of, vertex};
use crate::remote::{Asked, Grasp, Holding, Stopped};

fn depth() -> impl Strategy<Value = Depth> {
    prop_oneof![Just(Depth::Found), Just(Depth::Reranked)]
}

fn look() -> impl Strategy<Value = Look> {
    let (label, direction) = (
        lara_graph::EdgeLabel::new(2),
        lara_graph::Direction::Outgoing,
    );
    let step = oleaph_graph::Step::new(label, direction);
    let roster = |carried: Option<u16>, one: u32, other: u32, most: u32| {
        let [first, last] = [one.min(other), one.max(other)].map(oleaph_graph::Vgp::new);
        let labeled = carried.map(lara_graph::NodeLabel::new);
        oleaph_graph::Roster::new(labeled, first..=last, most)
    };
    let rosters = (
        (any::<Option<u16>>(), partition(), partition()),
        1..=oleaph_graph::Roster::MOST,
    )
        .prop_map(move |((carried, one, other), most)| roster(carried, one, other, most));
    prop_oneof![
        (partition(), any::<u32>()).prop_map(move |(vgp, node)| Look::Vertex(neighbors_of(
            vertex(vgp, node),
            label,
            direction
        ))),
        rosters.clone().prop_map(Look::Vertices),
        rosters.clone().prop_map(Look::Count),
        rosters.prop_map(Look::Tied),
        bytes().prop_map(Look::Value),
        bytes().prop_map(Look::Lifetime),
        bytes().prop_map(Look::Start),
        bytes().prop_map(Look::Query),
        (bytes(), proptest::collection::vec(bytes(), 0..3)).prop_map(|(start, ends)| {
            let span = Span::new(start, End::Unbounded).unwrap();
            Look::Mind(Mind::new(span, ends))
        }),
        (partition(), any::<u32>()).prop_map(move |(vgp, node)| Look::Walk(crate::Walk::new(
            vec![vertex(vgp, node)],
            vec![step]
        ))),
        (partition(), any::<u32>()).prop_map(move |(vgp, node)| Look::Common(crate::Common::new(
            [vertex(vgp, node), vertex(vgp, 0)],
            step
        ))),
        (bytes(), any::<u64>(), any::<bool>(), any::<u32>()).prop_map(
            |(start, most, is_back, count)| {
                let span = Span::new(start, End::Unbounded).unwrap();
                let order = if is_back {
                    Order::Descending
                } else {
                    Order::Ascending
                };
                let limit = Limit::entries(count.into()).within(most);
                Look::Sweep(Window::new(span, order, limit))
            }
        ),
    ]
}

/// The number of a partition: the widest an id has room for.
fn partition() -> impl Strategy<Value = u32> + Clone {
    0..1_u32 << 21
}

pub(super) fn sight() -> impl Strategy<Value = Sight> {
    prop_oneof![
        (partition(), any::<u32>()).prop_map(|(vgp, node)| Sight::Vertex(Ok(
            oleaph_graph::Found::Neighbors(vec![vertex(vgp, node)])
        ))),
        proptest::collection::vec((partition(), any::<u32>()), 0..4).prop_map(|page| {
            Sight::Vertices(
                page.into_iter()
                    .map(|(vgp, node)| vertex(vgp, node))
                    .collect(),
            )
        }),
        any::<u64>().prop_map(Sight::Count),
        any::<u64>().prop_map(|at| Sight::Minded(Version::new(at))),
        proptest::option::of(bytes()).prop_map(Sight::Value),
        Just(Sight::Lifetime(None)),
        Just(Sight::Lifetime(Some(Lifetime::Lasting))),
        any::<u64>()
            .prop_map(|end| { Sight::Lifetime(Some(Lifetime::Until(Deadline::from_nanos(end)))) }),
        (any::<u64>(), any::<u64>()).prop_map(|(epoch, at)| Sight::Start {
            shard: Shard::new(
                SpaceId::DEFAULT,
                ShardId::new(2),
                Span::new("a", End::Unbounded).unwrap(),
                Epoch::new(epoch),
            ),
            at: Version::new(at),
        }),
        (any::<u32>(), partition(), any::<u32>()).prop_map(|(taken, vgp, node)| Sight::Walked(
            crate::Walked::new(taken, Ok(vec![vertex(vgp, node)]))
        )),
        (
            proptest::collection::vec((bytes(), bytes()), 0..3),
            proptest::option::of(bytes())
        )
            .prop_map(|(held, next)| Sight::Swept(Swept::new(held, next))),
    ]
}

fn peer(seed: u8) -> Peer {
    let key = NodeSecret::from_seed([seed; 32]).transport_key();
    Peer::new(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000), key)
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..6)
}

fn deliver() -> impl Strategy<Value = Call> {
    let ids = proptest::collection::btree_set(any::<[u8; 20]>(), 0..4);
    (ids, bytes()).prop_map(|(ids, proof)| {
        let ids = ids.into_iter().map(oleaph_storage::MessageId::new);
        Call::Deliver(ids.collect(), proof)
    })
}

fn mails() -> impl Strategy<Value = Call> {
    let place = proptest::option::of(any::<(u64, u32)>());
    let own = ("[a-z0-9._-]{1,20}", place).prop_map(|(daemon, after)| {
        let id = |(at, index)| oleaph_storage::OutcallId::new(Version::new(at), index);
        Sought::Shard(daemon.parse().unwrap(), after.map(id))
    });
    let mail = proptest::option::of(any::<[u8; oleaph_storage::MailId::LEN]>());
    let area = (bytes(), "[a-z0-9._-]{1,20}", mail).prop_map(|(area, daemon, after)| {
        let after = after.map(oleaph_storage::MailId::from);
        Sought::Area(Prefix::new(area), daemon.parse().unwrap(), after)
    });
    prop_oneof![own, area].prop_map(Call::Mails)
}

fn txn() -> impl Strategy<Value = Call> {
    let progress = prop_oneof![
        Just(Progress::Prepared),
        Just(Progress::Decided),
        Just(Progress::Any),
        any::<u32>().prop_map(Progress::Turn)
    ];
    (any::<u128>(), progress)
        .prop_map(|(id, progress)| Call::Txn(oleaph_storage::TxnId::new(id), progress))
}

/// What a call draws random values of.
pub(super) fn chance() -> impl Strategy<Value = Chance> {
    let drawn = any::<[u8; 32]>().prop_map(Chance::Drawn);
    prop_oneof![Just(Chance::Call), Just(Chance::Missing), drawn]
}

/// Where a call is asked for from.
fn sender() -> impl Strategy<Value = Option<Sender>> {
    proptest::option::of(any::<u64>().prop_map(Sender::new))
}

fn query() -> impl Strategy<Value = Call> {
    let asked = (any::<(u64, u64)>(), chance(), any::<String>(), sender());
    asked.prop_map(|((at, now), chance, arg, from)| {
        let call = crate::fixture::call("get", &[&arg]).with_access(oleaph_storage::Access::Read);
        let call = call.sent_from(from);
        let now = Deadline::from_millis(now);
        let query = Query::new(Version::new(at), now, call).unwrap();
        Call::Query(Box::new(query.drawing_from(chance)))
    })
}

fn scout() -> impl Strategy<Value = Scout> {
    proptest::collection::btree_map("[a-f]", proptest::option::of(bytes()), 0..4).prop_map(
        |values| {
            let mut read = Scout::default();
            for (key, value) in values {
                read.read(key.into_bytes(), value);
            }
            read.scanned(
                &Span::new("m", End::Unbounded).unwrap(),
                vec![(b"n".to_vec(), b"1".to_vec())],
            );
            read
        },
    )
}

fn rehearse() -> impl Strategy<Value = Call> {
    let asked = (
        any::<(u64, u64)>(),
        chance(),
        any::<String>(),
        sender(),
        scout(),
    );
    asked.prop_map(|((at, now), chance, arg, from, read)| {
        let call = crate::fixture::call("get", &[&arg]).sent_from(from);
        let when = (Version::new(at), Deadline::from_millis(now));
        let ahead = Rehearse::new(when, call, read).unwrap();
        Call::Rehearse(Box::new(ahead.drawing_from(chance)))
    })
}

fn rehearsed() -> impl Strategy<Value = Reply> {
    let ran = (
        bytes(),
        scout(),
        proptest::collection::vec(bytes(), 0..3),
        0..4_u8,
        any::<u64>(),
    )
        .prop_map(|(told, read, written, came, burned)| {
            let digest = Digest::component(&told);
            let ended = |reply| Came::Ended(oleaph_storage::Metered::new(reply, burned));
            let (came, answers) = match came {
                0 => (ended(oleaph_storage::Interpreted::Failed(told)), None),
                1 => (ended(oleaph_storage::Interpreted::Replied(told)), None),
                2 => (Came::Looks, Some(Answers::default())),
                _ => (Came::Pays, None),
            };
            let ran = Rehearsal::new(digest.into(), came, read, written);
            Rehearsed::Ran(Box::new(ran.with_answers(answers)))
        });
    prop_oneof![
        ran,
        proptest::collection::vec(bytes(), 1..3)
            .prop_map(|keys| Rehearsed::Lacks(oleaph_storage::Missing::Keys(keys))),
        (1..4_u32).prop_map(|nodes| {
            let labels = |node| {
                oleaph_graph::GraphRead::Labels(oleaph_graph::GlobalVertexId::new(
                    oleaph_graph::Vgp::new(3),
                    lara_graph::NodeId::from(node),
                ))
            };
            let reads = (0..nodes).map(labels).collect();
            Rehearsed::Lacks(oleaph_storage::Missing::Graph(reads))
        }),
        any::<Option<u16>>().prop_map(|label| {
            let roster = oleaph_storage::group::roster(label.map(lara_graph::NodeLabel::new));
            Rehearsed::Lacks(oleaph_storage::Missing::Listed(roster))
        }),
        proptest::collection::vec(window(), 1..3)
            .prop_map(|windows| Rehearsed::Lacks(oleaph_storage::Missing::Windows(windows))),
    ]
    .prop_map(|rehearsed| Reply::Rehearsed(Box::new(rehearsed)))
}

pub(super) fn looking() -> impl Strategy<Value = AsOf> {
    (any::<u64>(), proptest::collection::vec(look(), 0..4))
        .prop_map(|(moment, looks)| AsOf::new(Deadline::from_millis(moment), looks))
}

/// Reads of keys by their places.
fn slices() -> impl Strategy<Value = Call> {
    (bytes(), bytes(), any::<u64>()).prop_map(|(start, key, at)| {
        let span = Span::new(start, End::Unbounded).unwrap();
        let slicing = Slicing::new(Place::Behind(at), at);
        Call::LatestSlice(span, slicing.knowing([(key, Known::Gone)]))
    })
}

/// Waits for what became of ingresses.
fn window() -> impl Strategy<Value = Window> {
    let order = prop_oneof![Just(Order::Ascending), Just(Order::Descending)];
    (order, any::<u64>(), any::<u64>()).prop_map(|(order, most, bytes)| {
        let span = left().keys().iter().next().unwrap();
        Window::new(span, order, Limit::entries(most).within(bytes))
    })
}

/// A call for proofs of as many windows as it may name, or of mails.
fn listing() -> impl Strategy<Value = Call> {
    let windows = (0..=super::super::MAX_WINDOWS, any::<u64>()).prop_map(|(count, since)| {
        Call::Listed(vec![Span::FULL.into(); count], Deadline::from_millis(since))
    });
    prop_oneof![windows, mails()]
}

fn watching() -> impl Strategy<Value = Call> {
    (
        proptest::collection::vec(
            (any::<[u8; 32]>(), any::<u64>()),
            0..=super::super::MOST_WATCHED,
        ),
        any::<u32>(),
    )
        .prop_map(|(ingresses, millis)| Call::Watch {
            ingresses,
            within: std::time::Duration::from_millis(u64::from(millis)),
        })
}

/// What is asked of the apps installed.
fn of_apps() -> impl Strategy<Value = Call> {
    prop_oneof![
        Just(Call::Face(crate::fixture::shop().into())),
        Just(Call::Face(Shown::beside(
            crate::fixture::shop(),
            Edition::of(Digest::component(b"tried")),
        ))),
        Just(Call::Editions(crate::fixture::shop())),
        Just(Call::Rollout(crate::fixture::shop())),
    ]
}

/// Reads of sorted sets and lists.
fn sets_and_lists() -> impl Strategy<Value = Call> {
    prop_oneof![
        (bytes(), bytes()).prop_map(|(head, name)| Call::LatestRanking(Ranking::new(
            oleaph_storage::Scores::new(head),
            Ask::Rank(name)
        ))),
        (bytes(), any::<u64>()).prop_map(|(head, at)| Call::LatestIndexing(Indexing::new(
            oleaph_storage::Members::new(head),
            Place::Ahead(at),
            Place::Behind(at)
        ))),
    ]
}

fn call() -> impl Strategy<Value = Call> {
    let read = prop_oneof![
        Just(Call::Begin),
        (any::<u64>(), bytes()).prop_map(|(at, key)| Call::Get {
            at: Version::new(at),
            key
        }),
        (any::<[u8; 32]>(), any::<u64>())
            .prop_map(|(ingress, expiry)| Call::Status { ingress, expiry }),
        deliver(),
        txn(),
    ];
    prop_oneof![
        txn(),
        (bytes(), proptest::collection::vec(bytes(), 0..3)).prop_map(|(key, proofs)| {
            let command = Command::Kv(WriteBatch::new().delete(key));
            Call::Grounded(Box::new(command), proofs)
        }),
        read.prop_map(|call| Call::Certified(Box::new(call))),
        Just(Call::Begin),
        (any::<u64>(), bytes()).prop_map(|(at, key)| Call::Get {
            at: Version::new(at),
            key
        }),
        (proptest::collection::vec(bytes(), 0..4), any::<u64>())
            .prop_map(|(keys, quota)| Call::Latest(keys, Quota::of(quota))),
        bytes().prop_map(Call::Stored),
        (proptest::collection::vec(bytes(), 0..4), any::<u32>()).prop_map(|(keys, millis)| {
            Call::Await {
                keys,
                within: std::time::Duration::from_millis(u64::from(millis)),
            }
        }),
        window().prop_map(Call::LatestRange),
        sets_and_lists(),
        slices(),
        (partition(), any::<u32>(), any::<u16>()).prop_map(|(vgp, node, label)| {
            Call::LatestGraph(neighbors_of(
                vertex(vgp, node),
                lara_graph::EdgeLabel::new(label),
                lara_graph::Direction::Incoming,
            ))
        }),
        looking().prop_map(Call::AsOf),
        any::<u64>().prop_map(|id| Call::Fate(lock(id))),
        Just(Call::Locked(vec![
            Span::FULL,
            Span::new("a", End::Before("b".into())).unwrap()
        ])),
        (".{0,8}", 0..=200_u16, depth())
            .prop_map(|(query, most, depth)| Call::Search(Search::new(query, most).at(depth))),
        (any::<u64>(), window()).prop_map(|(at, window)| Call::Scan {
            at: Version::new(at),
            window,
        }),
        (bytes(), bytes()).prop_map(|(key, value)| {
            Call::Propose(Command::Kv(WriteBatch::new().put(key, value)))
        }),
        bytes().prop_map(Call::Submit),
        (any::<[u8; 32]>(), any::<u64>())
            .prop_map(|(ingress, expiry)| Call::Status { ingress, expiry }),
        watching(),
        listing(),
        any::<u64>().prop_map(Call::Successions),
        Just(Call::Reshaped),
        query(),
        rehearse(),
        of_apps(),
        any::<[u8; 20]>().prop_map(|digest| Call::Readiness(Digest::new(digest))),
        prop_oneof![parting(), publishing()],
        bytes().prop_map(Call::Run),
        any::<u64>().prop_map(|at| Call::Parcel {
            at: Version::new(at),
            span: left().keys().iter().next().unwrap()
        }),
        Just(Call::Digests(left().keys().iter().next().unwrap())),
        (
            any::<(u64, u64)>(),
            proptest::collection::vec(any::<u64>(), 0..3),
            bytes(),
            bytes(),
            any::<bool>()
        )
            .prop_map(|((gate, seq), given_up, key, value, early)| Call::Accept {
                id: FastId::new(gate, seq),
                given_up: given_up.into_iter().collect::<GivenUp>(),
                batch: WriteBatch::new().put(key, value),
                wait: if early { Wait::Appended } else { Wait::Applied },
            }),
        (any::<(u64, u64)>(), bytes()).prop_map(|((gate, seq), key)| Call::Witness {
            id: FastId::new(gate, seq),
            batch: WriteBatch::new().delete(key),
        }),
        keeping(),
    ]
}

/// Asks of what a node keeps in chunks.
fn keeping() -> impl Strategy<Value = Call> {
    sharing().prop_map(Call::Share)
}

fn sharing() -> impl Strategy<Value = Sharing> {
    let name = any::<[u8; 32]>().prop_map(ChunkName::from_bytes);
    prop_oneof![
        chunk().prop_map(|chunk| Sharing::Hold(Share::Whole(chunk))),
        name.clone()
            .prop_map(|name| Sharing::Give(name, Part::Whole)),
        name.clone()
            .prop_map(|name| Sharing::Affirm(name, Part::Whole)),
        name.prop_map(Sharing::Any),
    ]
}

fn chunk() -> impl Strategy<Value = Chunk> {
    proptest::collection::vec(any::<u8>(), 1..64).prop_map(|bytes| Chunk::new(bytes).unwrap())
}

/// A parcel of `entries`, cut from a state that holds them.
fn parcel_of(entries: &[(Vec<u8>, Vec<u8>)]) -> Option<oleaph_storage::Parcel> {
    let mut state = KvState::default();
    let batch = entries
        .iter()
        .fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(key.clone(), value.clone())
        });
    let _written = state.apply(Version::new(1), Command::Kv(batch)).sure();
    let mut export =
        oleaph_storage::Export::new(Span::FULL, Version::new(1), oleaph_storage::Cut::DEFAULT);
    export.next_parcel(&state).sure().unwrap()
}

/// The lock of transaction `id`.
fn lock(id: u64) -> oleaph_storage::Lock {
    let primary = oleaph_storage::Primary::new(SpaceId::DEFAULT, "p");
    oleaph_storage::Lock::new(
        oleaph_storage::TxnId::new(id.into()),
        primary,
        Deadline::from_millis(id),
    )
}

fn faced() -> impl Strategy<Value = crate::Faced> {
    let face = prop_oneof![
        Just(oleaph_storage::Face::Procedures),
        Just(oleaph_storage::Face::Handler)
    ];
    let reads = prop_oneof![
        Just(oleaph_storage::Reads::Agreed),
        Just(oleaph_storage::Reads::OneNode)
    ];
    let limits = prop_oneof![
        Just(oleaph_rates::Rules::default()),
        Just(oleaph_rates::Rules::read(
            "5 1000 address /a\n1 9 caller POST /*"
        )),
        Just(oleaph_rates::Rules::Unreadable),
    ];
    let sizes = (1..=32_u16, 1..=32_u16);
    (face, sizes, limits, reads).prop_map(|(face, (request, response), limits, reads)| {
        let bodies = oleaph_storage::Bodies::new(request, response).unwrap();
        let pauses = if response > 16 {
            "none"
        } else {
            "POST+/a@7,/*@8"
        };
        let faced = crate::Faced::new(face, bodies)
            .limited(limits)
            .read_by(reads);
        let built = (request > 16).then(|| b"{}".to_vec());
        faced.paused(pauses.parse().unwrap()).made(built)
    })
}

/// What shows that a node has a chunk.
fn proof() -> impl Strategy<Value = Proof> {
    (chunk(), any::<u64>()).prop_map(|(chunk, draw)| {
        let share = Share::Whole(chunk);
        let challenge = share.challenge(Part::Whole, draw).unwrap();
        let Sharing::Prove(_, _, leaf) = challenge.question() else {
            panic!("{challenge:?}");
        };
        share.prove(leaf).unwrap()
    })
}

fn editions() -> impl Strategy<Value = Reply> {
    (any::<[u8; 20]>(), any::<Option<String>>()).prop_map(|(digest, stopped)| {
        let left = stopped.map_or(Left::Some, Left::Stopped);
        Reply::Editions(Box::new(Editions::new(Digest::new(digest))), left)
    })
}

fn appended() -> impl Strategy<Value = Reply> {
    (
        any::<(u64, u64)>(),
        proptest::collection::btree_map(any::<u64>().prop_map(NodeId::new), any::<u64>(), 0..4),
        any::<prop::sample::Index>(),
    )
        .prop_map(|((term, index), witnesses, needed)| Reply::Appended {
            term,
            index,
            needed: needed.index(witnesses.len().checked_add(1).unwrap()),
            witnesses,
        })
}

fn stopped() -> impl Strategy<Value = Stopped> {
    let wants = "[a-z]{1,4}".prop_map(|name| {
        let mut asking = Asking::new(Some(Answers::default()));
        let request = oleaph_storage::Request::new(Method::Post, &format!("http://{name}/"), 1);
        assert!(matches!(asking.ask(request), Ok(None)));
        let wanted = Box::new(asking.wanted().unwrap());
        let place = format!("{name}.example").parse().unwrap();
        Stopped::Wants(wanted, Destinations::new([place]))
    });
    prop_oneof![wants, Just(Stopped::InTheWay)]
}

/// What a call across shards asks of one, and the leader answers.
fn holding() -> impl Strategy<Value = (Holding, Grasp)> {
    let number = || any::<[u8; 16]>().prop_map(RequestId::hashed);
    let part = (bytes(), bytes()).prop_map(|(read, write)| {
        let mut draft = Draft::new(Version::new(1));
        draft.note_read(&read);
        draft.put(write, "v");
        draft.into_part(SpaceId::DEFAULT)
    });
    let writes = (bytes(), bytes())
        .prop_map(|(key, value)| Asked::Write(Command::Kv(WriteBatch::new().put(key, value))));
    let asked = prop_oneof![
        part.prop_map(Asked::Take),
        number().prop_map(Asked::Outlast),
        Just(Asked::Renew),
        Just(Asked::Yield),
        Just(Asked::Release),
        writes,
    ];
    let footing = prop_oneof![Just(Footing::New), Just(Footing::Paid)];
    let places = "[a-z]{1,4}"
        .prop_map(|name| Destinations::new([format!("{name}.example").parse().unwrap()]));
    let grasp = prop_oneof![
        places.prop_map(Grasp::Stands),
        number().prop_map(Grasp::Barred),
        Just(Grasp::Done),
    ];
    let holding = ((number(), footing), asked).prop_map(|(call, asks)| Holding::new(call, asks));
    (holding, grasp)
}

fn prepared() -> impl Strategy<Value = Reply> {
    any::<[u64; 3]>().prop_map(|[at, first, end]| {
        let moments = Moments::since(Deadline::from_millis(first));
        Reply::Applied(Outcome::Prepared {
            version: Version::new(at),
            moments: moments.until(Deadline::from_millis(end)),
        })
    })
}

pub(super) fn reply() -> impl Strategy<Value = Reply> {
    let node = proptest::option::of(any::<u64>().prop_map(NodeId::new));
    prop_oneof![
        any::<u8>().prop_map(|seed| Reply::Map {
            registry: Box::new(Registry::read(&KvState::default()).unwrap()),
            peers: BTreeMap::from([(NodeId::new(1), peer(seed))]),
        }),
        any::<u64>().prop_map(|at| Reply::Begun {
            shard: left(),
            at: Version::new(at)
        }),
        proptest::option::of(bytes()).prop_map(Reply::Value),
        proptest::collection::vec((bytes(), bytes()), 0..3).prop_map(Reply::Entries),
        any::<u64>().prop_map(|count| Reply::Ranked(Ranked::Count(count))),
        (any::<u64>(), proptest::collection::vec(bytes(), 0..3))
            .prop_map(|(length, values)| Reply::Indexed(Indexed::Window { length, values })),
        proptest::collection::vec((partition(), any::<u32>()), 0..3).prop_map(|ends| {
            Reply::Graph(Ok(oleaph_graph::Found::Neighbors(
                ends.into_iter()
                    .map(|(partition, number)| vertex(partition, number))
                    .collect(),
            )))
        }),
        partition().prop_map(|vgp| Reply::Graph(Err(oleaph_graph::Refusal::Unheld(
            oleaph_graph::Vgp::new(vgp)
        )))),
        proptest::collection::vec(sight(), 0..4).prop_map(Reply::AsOf),
        (bytes(), 0..3_u64).prop_map(|(value, locks)| {
            let found = Reply::Values(Version::new(1), vec![Some(value)]);
            Reply::Beside(Box::new(found), (0..locks).map(lock).collect())
        }),
        Just(Reply::Fate(oleaph_storage::Fate::Forgotten)),
        any::<u64>().prop_map(|id| Reply::Locked(vec![(b"k".to_vec(), lock(id))])),
        Just(Reply::Unsettled(Unsettled::Forgotten)),
        any::<u64>().prop_map(|closed| Reply::Unsettled(Unsettled::Open {
            closed: Deadline::from_millis(closed)
        })),
        proptest::collection::vec((bytes(), any::<u16>(), ".{0,8}", any::<u64>()), 0..3).prop_map(
            |hits| Reply::Found(
                left(),
                hits.into_iter()
                    .map(|(key, passage, text, score)| Hit::new(key, passage, text, score))
                    .collect()
            )
        ),
        prepared(),
        node.clone().prop_map(Reply::NotLeader),
        node.prop_map(Reply::Discarded),
        Just(Reply::Misrouted(left())),
        any::<u128>()
            .prop_map(|id| Reply::Refused(Abort::RolledBack(oleaph_storage::TxnId::new(id)))),
        Just(Reply::NoReplica),
        Just(Reply::TooLarge),
        ".{0,8}".prop_map(Reply::Failed),
        status().prop_map(Reply::Status),
        proptest::collection::vec(status(), 0..4).prop_map(Reply::Statuses),
        bytes().prop_map(Reply::Certified),
        Just(Reply::Uncertified),
        bytes().prop_map(Reply::Listed),
        bytes().prop_map(Reply::Successions),
        bytes().prop_map(Reply::Reshaped),
        editions(),
        rolled(),
        (any::<[u8; 20]>(), faced())
            .prop_map(|(digest, faced)| Reply::Face(Digest::new(digest), faced)),
        proptest::option::of(prop_oneof![
            Just(oleaph_storage::Readiness::Ready),
            Just(oleaph_storage::Readiness::Preparing),
            Just(oleaph_storage::Readiness::Unfit)
        ])
        .prop_map(Reply::Readiness),
        parted(),
        noted(),
        bytes().prop_map(Reply::Ran),
        proptest::collection::vec((bytes(), bytes()), 0..3)
            .prop_map(|entries| Reply::Parcel(parcel_of(&entries))),
        proptest::collection::vec(any::<[u8; 32]>(), 0..3).prop_map(|digests| {
            Reply::Digests(digests.into_iter().map(ParcelDigest::new).collect())
        }),
        appended(),
        proptest::option::of(any::<(u64, u64)>()).prop_map(|recorded| {
            Reply::Witnessed(recorded.map_or(Witnessed::Declined, |(term, incarnation)| {
                Witnessed::Recorded { term, incarnation }
            }))
        }),
        any::<[u8; 32]>().prop_map(|hash| Reply::Held(ChunkName::from_bytes(hash))),
        proptest::collection::vec(chunk().prop_map(Share::Whole), 0..3).prop_map(Reply::Shares),
        proof().prop_map(Reply::Proof),
        rehearsed(),
    ]
}

fn status() -> impl Strategy<Value = Status> {
    prop_oneof![
        any::<u64>().prop_map(|at| Status::Applied(Outcome::Committed(Version::new(at)))),
        Just(Status::Misrouted(left())),
        Just(Status::Unapplied),
        Just(Status::Forbidden),
        Just(Status::Pending),
        Just(Status::Expired),
        Just(Status::Forgotten),
        Just(Status::Ungrounded),
    ]
}

#[cfg(feature = "bft")]
#[test]
fn what_became_of_a_step_of_an_import_reads_back() {
    use oleaph_bft::Unimported;
    let imported = Reply::Status(Status::Imported);
    assert_eq!(imported.encode().unwrap(), [STATUSED, 8], "imported");
    let missing = Reply::Status(Status::Unimported(Unimported::Missing(3)));
    assert_eq!(
        missing.encode().unwrap(),
        [STATUSED, 9, 7, 3, 0, 0, 0, 0, 0, 0, 0],
        "three parcels missing"
    );
    let drafted = Reply::Status(Status::Drafted(oleaph_storage::PartDigest::new([4; 32])));
    let mut expected = vec![STATUSED, 10];
    expected.extend([4; 32]);
    assert_eq!(drafted.encode().unwrap(), expected, "drafted");
    for reply in [
        imported,
        missing,
        drafted,
        Reply::Status(Status::Unimported(Unimported::Unfed)),
    ] {
        let bytes = reply.encode().unwrap();
        assert_eq!(Reply::decode(&bytes).unwrap(), reply, "{reply:?}");
    }
    assert_eq!(
        Reply::decode(&[STATUSED, 9, 99]),
        Err(oleaph_codec::DecodeError::Tag(99)),
        "an unknown reason"
    );
}

/// It goes to the node that runs the call, and not into the shard's log.
#[test]
fn where_a_call_is_asked_for_from_goes_with_it_but_is_not_written() {
    let call = crate::fixture::call("get", &["k"]);
    let sent = call.clone().sent_from(Some(Sender::new(7)));
    let asked = Request::Shard(ShardId::new(1), Call::Propose(Command::Call(sent.clone())));
    let read = Request::decode(&asked.encode().unwrap());
    assert_eq!(read.as_ref(), Ok(&asked));
    assert_ne!(
        asked,
        Request::Shard(ShardId::new(1), Call::Propose(Command::Call(call.clone())))
    );
    let written = |command: Command| command.encode().unwrap().payload().to_vec();
    assert_eq!(written(Command::Call(sent)), written(Command::Call(call)));
}

#[test]
fn a_query_and_a_run_ahead_run_an_app() {
    let call = crate::fixture::call("get", &["k"]);
    let when = (Version::ZERO, Deadline::from_millis(1));
    let ahead = Rehearse::new(when, call.clone(), Scout::default()).unwrap();
    let query = call.with_access(oleaph_storage::Access::Read);
    let query = Query::new(when.0, when.1, query).unwrap();
    assert!(Call::Rehearse(Box::new(ahead)).runs_an_app(), "ahead");
    assert!(Call::Query(Box::new(query)).runs_an_app(), "a query");
    assert!(!Call::Procedures.runs_an_app(), "a lookup");
}

#[test]
fn what_a_call_run_ahead_came_to_reads_back() {
    let said = oleaph_storage::Interpreted::Replied(b"done".to_vec());
    let ended = Came::Ended(oleaph_storage::Metered::new(said, 7));
    for came in [ended, Came::Looks, Came::Pays] {
        for answers in [None, Some(Answers::default())] {
            let release = Digest::component(b"shop").into();
            let ran = Rehearsal::new(release, came.clone(), Scout::default(), Vec::new());
            let ran = ran.with_answers(answers.clone());
            assert_eq!((ran.came(), ran.answers()), (&came, answers.as_ref()));
            let reply = Reply::Rehearsed(Box::new(Rehearsed::Ran(Box::new(ran))));
            assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
        }
    }
}

#[test]
fn a_later_turn_shows_that_an_earlier_one_is_prepared() {
    let digest = [1; 32];
    let moments = Moments::since(Deadline::ZERO);
    let prepared = oleaph_storage::Stage::Prepared {
        outline: oleaph_storage::OutlineDigest::new(digest),
        part: oleaph_storage::PartDigest::new(digest),
        turn: 2,
        moments,
    };
    let reaches = |turn| Progress::Turn(turn).is_reached_at(Some(prepared));
    assert_eq!([1, 2, 3].map(reaches), [true, true, false]);
    assert!(!Progress::Turn(0).is_reached_at(None));
}

#[test]
fn a_reply_lists_at_most_so_many_digests() {
    let digest = ParcelDigest::new([7; 32]);
    let most = Reply::Digests(vec![digest; MAX_DIGESTS]);
    let mut bytes = most.encode().unwrap();
    assert_eq!(bytes.get(..5), Some(&[DIGESTED, 0, 4, 0, 0][..]), "a count");
    assert_eq!(Reply::decode(&bytes), Ok(most), "as many as may be");
    drop(bytes.splice(1..5, 1025_u32.to_le_bytes()));
    bytes.extend([7; 32]);
    assert_eq!(
        Reply::decode(&bytes),
        Err(oleaph_codec::DecodeError::Invalid),
        "one too many"
    );
}

#[test]
fn an_answer_that_a_write_was_appended_names_each_voter_once_and_so_many() {
    let appended = |voters: std::ops::Range<u64>| Reply::Appended {
        term: 1,
        index: 2,
        witnesses: voters.map(|voter| (NodeId::new(voter), 7)).collect(),
        needed: 1,
    };
    let most = appended(0..256);
    let bytes = most.encode().unwrap();
    assert_eq!(Reply::decode(&bytes), Ok(most), "as many as may be");
    let over = appended(0..257).encode().unwrap();
    assert_eq!(
        Reply::decode(&over),
        Err(oleaph_codec::DecodeError::Invalid),
        "one too many"
    );
    let mut twice = appended(0..2).encode().unwrap();
    let last = twice.len().checked_sub(20).unwrap();
    drop(twice.splice(last..last.checked_add(8).unwrap(), 0_u64.to_le_bytes()));
    assert_eq!(
        Reply::decode(&twice),
        Err(oleaph_codec::DecodeError::Invalid),
        "a voter named twice"
    );
    let needing = |count: u32| {
        let mut encoded = appended(0..3).encode().unwrap();
        let at = encoded.len().checked_sub(4).unwrap();
        drop(encoded.splice(at.., count.to_le_bytes()));
        Reply::decode(&encoded)
    };
    let every = Reply::Appended {
        term: 1,
        index: 2,
        witnesses: (0..3).map(|voter| (NodeId::new(voter), 7)).collect(),
        needed: 3,
    };
    assert_eq!(needing(3), Ok(every), "every voter's record");
    let invalid = Err(oleaph_codec::DecodeError::Invalid);
    assert_eq!(needing(4), invalid, "more records than voters");
    let alone = Reply::Appended {
        term: 1,
        index: 2,
        witnesses: BTreeMap::new(),
        needed: 0,
    };
    assert_eq!(
        Reply::decode(&alone.encode().unwrap()),
        Ok(alone),
        "none, of a leader that votes alone"
    );
}

/// Asserts that a request holding `most` of something decodes, and one
/// holding one more does not.
fn holds_at_most(request: impl Fn(usize) -> Request, most: usize) {
    let at_most = request(most);
    let decoded = Request::decode(&at_most.encode().unwrap());
    assert_eq!(decoded, Ok(at_most), "as many as may be");
    let more = Request::decode(&request(most.checked_add(1).unwrap()).encode().unwrap());
    assert_eq!(
        more,
        Err(oleaph_codec::DecodeError::Invalid),
        "one too many"
    );
}

#[test]
fn a_write_names_at_most_so_many_given_up_on() {
    let accept = |count: usize| {
        let count = u64::try_from(count).unwrap();
        let call = Call::Accept {
            id: FastId::new(1, count.checked_add(1).unwrap()),
            given_up: (1..=count).collect::<GivenUp>(),
            batch: WriteBatch::new().put("a", "1"),
            wait: Wait::Appended,
        };
        Request::Shard(ShardId::new(1), call)
    };
    holds_at_most(
        accept,
        usize::try_from(super::super::MOST_GIVEN_UP).unwrap(),
    );
}

#[test]
fn a_watch_watches_at_most_so_many_ingresses() {
    let watch = |count| Call::Watch {
        ingresses: vec![([7; 32], 9); count],
        within: std::time::Duration::from_millis(5),
    };
    holds_at_most(
        |count| Request::Shard(ShardId::new(1), watch(count)),
        super::super::MOST_WATCHED,
    );
}

#[test]
fn a_call_reads_at_most_so_many_latest_keys() {
    let latest = |count| Call::Latest(vec![b"k".to_vec(); count], Quota::MOST);
    holds_at_most(
        |count| Request::Shard(ShardId::new(1), latest(count)),
        super::super::MOST_LATEST,
    );
}

#[test]
fn a_call_reads_at_most_so_many_vertices_as_of_a_moment() {
    let read = neighbors_of(
        vertex(1, 1),
        lara_graph::EdgeLabel::new(2),
        lara_graph::Direction::Outgoing,
    );
    let moment = Deadline::from_millis(4);
    let reads = |count| Call::AsOf(AsOf::new(moment, vec![Look::Vertex(read); count]));
    holds_at_most(
        |count| Request::Shard(ShardId::new(1), reads(count)),
        super::super::MOST_LATEST,
    );
}

#[test]
fn a_call_minds_the_ends_of_at_most_so_many_keys() {
    let mind = |count| Mind::new(Span::FULL, vec![b"k".to_vec(); count]);
    let minds = |count| Call::AsOf(AsOf::new(Deadline::ZERO, vec![Look::Mind(mind(count))]));
    holds_at_most(
        |count| Request::Shard(ShardId::new(1), minds(count)),
        super::super::MOST_LATEST,
    );
}

#[test]
fn a_call_awaits_at_most_so_many_keys() {
    let awaited = |count| Call::Await {
        keys: vec![b"k".to_vec(); count],
        within: std::time::Duration::from_secs(2),
    };
    holds_at_most(
        |count| Request::Shard(ShardId::new(1), awaited(count)),
        super::super::MOST_LATEST,
    );
}

#[test]
fn a_listed_call_names_as_many_windows_as_a_listing_holds_proofs() {
    let listed = |count| Call::Listed(vec![Span::FULL.into(); count], Deadline::ZERO);
    holds_at_most(|count| Request::Shard(ShardId::new(3), listed(count)), 16);
}

#[test]
fn a_grounded_call_holds_as_many_proofs_as_an_outline_has_parts() {
    let grounded = |count| {
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let call = Call::Grounded(Box::new(command), vec![vec![7]; count]);
        Request::Shard(ShardId::new(3), call)
    };
    holds_at_most(grounded, oleaph_storage::MAX_PARTS);
}

#[test]
fn a_certified_call_holds_no_other() {
    let nested = |depth| {
        let shard = Request::Shard(ShardId::new(3), Call::Certified(Box::new(Call::Begin)));
        let mut bytes = shard.encode().unwrap();
        let begin = bytes.pop().unwrap();
        let certify = *bytes.last().unwrap();
        bytes.extend(std::iter::repeat_n(certify, depth));
        bytes.push(begin);
        bytes
    };
    assert!(Request::decode(&nested(0)).is_ok(), "a read");
    assert!(Request::decode(&nested(1)).is_err(), "not another");
    // Whoever sends it does not choose how deep a stack reading it takes.
    let deep = nested(1 << 20);
    assert!(Request::decode(&deep).is_err(), "however many");
}

#[test]
fn only_what_is_asked_of_apps_is_asked_of_an_area_s() {
    let within = |asked| {
        let call = Call::Within(Prefix::new(b"shop/"), Box::new(asked));
        Request::Shard(ShardId::new(3), call)
    };
    let read = |request: &Request| Request::decode(&request.encode().unwrap());
    let face = || Call::Face(crate::fixture::shop().into());
    for asked in [
        face(),
        Call::Editions(crate::fixture::shop()),
        Call::Rollout(crate::fixture::shop()),
        Call::Parting(Parting::Held(Digest::component(b"part"))),
        Call::Parting(Parting::Lacking {
            app: None,
            parts: Vec::new(),
        }),
        Call::Publish(Publishing::Turn(crate::fixture::shop())),
    ] {
        let request = within(asked);
        assert_eq!(read(&request), Ok(request));
    }
    let nested = Call::Within(Prefix::new(b"shop/"), Box::new(face()));
    for asked in [Call::Begin, Call::Certified(Box::new(Call::Begin)), nested] {
        assert!(read(&within(asked.clone())).is_err(), "{asked:?}");
    }
}

#[test]
fn requests_have_a_fixed_encoding() {
    assert_eq!(Request::Map.encode().unwrap(), [1], "map");
    let begin = Request::Shard(ShardId::new(3), Call::Begin);
    assert_eq!(
        begin.encode().unwrap(),
        [2, 3, 0, 0, 0, 0, 0, 0, 0, 1],
        "begin on shard 3"
    );
    assert_eq!(Reply::NoReplica.encode().unwrap(), [10], "no replica");
    assert_eq!(
        Reply::NotLeader(None).encode().unwrap(),
        [6, 0],
        "no leader known"
    );
}

#[test]
fn how_far_a_walk_was_taken_reads_back() {
    let label = lara_graph::EdgeLabel::new(2);
    let steps = [crate::Step::new(label, lara_graph::Direction::Outgoing); 3];
    let end = vec![vertex(7, 1), vertex(9, 2)];
    let walked = crate::Walked::new(2, Ok(end.clone()));
    let sent = Reply::AsOf(vec![Sight::Walked(walked)]).encode().unwrap();
    let Ok(Reply::AsOf(sights)) = Reply::decode(&sent) else {
        panic!("not read back: {sent:?}");
    };
    let [Sight::Walked(told)] = &*sights else {
        panic!("not a walk: {sights:?}");
    };
    let (reached, left) = told.clone().into_reached(&steps).unwrap();
    assert_eq!(reached, Ok(end), "where it came to");
    assert_eq!(left.len(), 1, "the hops left");
}

#[test]
fn how_far_a_transaction_is_to_have_come_reads_back() {
    let turn = Progress::Turn(7);
    for progress in [Progress::Prepared, Progress::Decided, Progress::Any, turn] {
        let mut bytes = Vec::new();
        progress.encode(&mut bytes);
        assert_eq!(
            Progress::decode(&mut oleaph_codec::Reader::new(&bytes)),
            Ok(progress)
        );
    }
}

proptest! {
    #[test]
    fn requests_roundtrip(shard in any::<u64>(), call in call()) {
        let request = Request::Shard(ShardId::new(shard), call);
        prop_assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
    }

    #[test]
    fn replies_roundtrip(reply in reply()) {
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }

    // One call in some forty is of these, and one of these in seven a walk:
    // too few of the calls above to tell each time that it reads back.
    #[test]
    fn looks_roundtrip(asked in looking()) {
        let request = Request::Shard(ShardId::new(2), Call::AsOf(asked));
        prop_assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
    }

    #[test]
    fn sights_roundtrip(found in proptest::collection::vec(sight(), 0..4)) {
        let reply = Reply::AsOf(found);
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }

    // Too few of the calls and replies above are of these, too.
    #[test]
    fn what_is_asked_for_jobs_and_told_roundtrips(call in prop_oneof![publishing(), hearing()], told in noted()) {
        let request = Request::Shard(ShardId::new(2), call);
        prop_assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
        prop_assert_eq!(Reply::decode(&told.encode().unwrap()), Ok(told));
    }

    #[test]
    fn what_is_held_roundtrips((asked, told) in holding()) {
        let request = Request::Shard(ShardId::new(2), Call::Hold(Box::new(asked)));
        prop_assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
        let reply = Reply::Grasped(told);
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }

    #[test]
    fn why_a_call_stopped_roundtrips(stopped in stopped()) {
        let reply = Reply::Stopped(stopped);
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        drop(Request::decode(&bytes));
        drop(Reply::decode(&bytes));
    }
}

/// The digests of parts of apps' bodies.
fn app_parts() -> impl Strategy<Value = Vec<Digest>> {
    proptest::collection::vec(any::<[u8; 20]>().prop_map(Digest::new), 0..4)
}

/// Asks about the parts of apps' bodies.
fn parting() -> impl Strategy<Value = Call> {
    prop_oneof![
        app_parts().prop_map(|parts| Parting::Lacking {
            app: Some(crate::fixture::shop()),
            parts,
        }),
        any::<[u8; 20]>().prop_map(|digest| Parting::Held(Digest::new(digest))),
    ]
    .prop_map(Call::Parting)
}

/// The answers to those.
fn parted() -> impl Strategy<Value = Reply> {
    prop_oneof![
        (app_parts(), proptest::option::of(any::<[u8; 20]>())).prop_map(|(parts, base)| {
            let base = base.map(Digest::new);
            let lacked = |part| oleaph_storage::Lacked::new(part, base);
            Parted::Lacking(parts.into_iter().map(lacked).collect())
        }),
        proptest::option::of(bytes())
            .prop_map(|part| Parted::Held(part.map(|part| oleaph_storage::Packed::kept(&part)))),
    ]
    .prop_map(Reply::Parted)
}

/// How far a version is that just set out, if one did.
fn rolled() -> impl Strategy<Value = Reply> {
    let rollout = |turn: Option<u64>| {
        let turn = turn?;
        let underway = Underway::new(Plan::default(), Deadline::from_nanos(turn))?;
        let versions = (Digest::component(b"new"), Digest::component(b"old"));
        let rollout = Rollout::new(turn, versions, underway);
        Some(Box::new(rollout))
    };
    any::<Option<u64>>().prop_map(move |turn| Reply::Rollout(rollout(turn)))
}

/// A change of an app's versions.
fn history() -> History {
    let by = "0 live 000000000000 operator".parse();
    History::new(vec![by.unwrap()])
}

/// Asks for the jobs that put versions of apps.
fn publishing() -> impl Strategy<Value = Call> {
    let ids = || any::<[u8; 16]>().prop_map(oleaph_jobs::PublisherId::new);
    prop_oneof![
        proptest::option::of(ids()).prop_map(Publishing::Publishers),
        Just(Publishing::Turn(crate::fixture::shop())),
        Just(Publishing::History(crate::fixture::shop())),
        any::<[u8; 32]>().prop_map(Publishing::Lacking),
        bytes().prop_map(Publishing::Delivery),
    ]
    .prop_map(Call::Publish)
}

/// Asks about the words of apps.
fn hearing() -> impl Strategy<Value = Call> {
    prop_oneof![
        (bytes(), any::<u64>())
            .prop_map(|(word, since)| Hearing::Said(word, Deadline::from_nanos(since))),
        bytes().prop_map(Hearing::Told),
        bytes().prop_map(Hearing::Stands),
    ]
    .prop_map(Call::Hearing)
}

/// The answers to those.
fn noted() -> impl Strategy<Value = Reply> {
    let github = "shop bucket:site github https://token.actions.githubusercontent.com 1 2 \
                  .github/workflows/deploy.yml candidate branch:main";
    let standing = (any::<[u8; 16]>(), any::<u64>()).prop_map(move |(id, turn)| {
        let enrolment = github.parse().expect("an enrolment");
        let standing = oleaph_meta::Standing::new(enrolment, turn);
        (oleaph_jobs::PublisherId::new(id), standing)
    });
    let lacked = app_parts().prop_map(|parts| {
        let lacked = |part| oleaph_storage::Lacked::new(part, None);
        parts.into_iter().map(lacked).collect()
    });
    prop_oneof![
        proptest::collection::vec(standing, 0..3).prop_map(Noted::Publishers),
        any::<u64>().prop_map(Noted::Turn),
        Just(Noted::History(history())),
        proptest::option::of(lacked).prop_map(Noted::Lacking),
        Just(Noted::Taken),
        Just(Noted::Heard),
        ".{0,16}".prop_map(Noted::Refused),
    ]
    .prop_map(Reply::Noted)
}
