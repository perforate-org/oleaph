use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_codec::Reader;
use oleaph_storage::{Command, KvState, Retention, Score, Scores, Version, WriteBatch};
use proptest::prelude::*;

use super::{Ask, Body as _, Order, Place, Ranked, Ranking, Standing};

/// The keys a set of `members` is kept in, as scripts write them.
fn kept(set: &Scores, members: &BTreeMap<Vec<u8>, Score>) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let head = (!members.is_empty()).then(|| {
        (
            set.members().head().to_vec(),
            members.len().to_string().into_bytes(),
        )
    });
    let each = members.iter().flat_map(|(name, score)| {
        [
            (set.scored(name).key().to_vec(), score.encode().to_vec()),
            (set.ranked(*score, name), Vec::new()),
        ]
    });
    head.into_iter().chain(each).collect()
}

/// The same keys in a state's tree.
fn state(keys: &BTreeMap<Vec<u8>, Vec<u8>>) -> KvState {
    let mut state = KvState::new(Retention::new(NonZeroU64::new(4).unwrap()));
    let batch = keys.iter().fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(key.clone(), value.clone())
    });
    let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
    state
}

fn within(score: Score, low: Bound<Score>, high: Bound<Score>) -> bool {
    std::ops::RangeBounds::contains(&(low, high), &score)
}

/// What Redis answers: its index arithmetic, with negative indexes.
fn modelled(members: &BTreeMap<Vec<u8>, Score>, ask: &Ask) -> Ranked {
    let mut sorted: Vec<(Vec<u8>, Score)> = members
        .iter()
        .map(|(name, score)| (name.clone(), *score))
        .collect();
    sorted.sort_by(|(a, x), (b, y)| x.cmp(y).then(a.cmp(b)));
    match ask {
        Ask::Window {
            low,
            high,
            first,
            last,
            order,
        } => {
            let mut chosen: Vec<_> = sorted
                .into_iter()
                .filter(|(_, score)| within(*score, *low, *high))
                .collect();
            if *order == Order::Descending {
                chosen.reverse();
            }
            let n = i128::try_from(chosen.len()).unwrap();
            let index = |place: Place| match place {
                Place::Ahead(at) => i128::from(at),
                Place::Behind(at) => (-1_i128).checked_sub(i128::from(at)).unwrap(),
            };
            let (mut start, mut end) = (index(*first), index(*last));
            if start < 0 {
                start = start.checked_add(n).unwrap();
            }
            if end < 0 {
                end = end.checked_add(n).unwrap();
            }
            start = start.max(0);
            if start > end || start >= n {
                return Ranked::Window(Vec::new());
            }
            end = end.min(n.checked_sub(1).unwrap());
            let (start, end) = (
                usize::try_from(start).unwrap(),
                usize::try_from(end).unwrap(),
            );
            Ranked::Window(
                chosen
                    .into_iter()
                    .take(end.checked_add(1).unwrap())
                    .skip(start)
                    .collect(),
            )
        }
        Ask::Count { low, high } => Ranked::Count(
            sorted
                .iter()
                .filter(|(_, score)| within(*score, *low, *high))
                .count()
                .try_into()
                .unwrap(),
        ),
        Ask::Rank(name) => Ranked::Rank(sorted.iter().position(|(other, _)| other == name).map(
            |rank| Standing {
                score: members[name],
                rank: rank.try_into().unwrap(),
                count: sorted.len().try_into().unwrap(),
            },
        )),
    }
}

fn score() -> impl Strategy<Value = Score> {
    prop_oneof![
        prop::sample::select(vec![-1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5])
            .prop_map(|value| Score::new(value).unwrap()),
        Just(Score::new(f64::INFINITY).unwrap()),
        Just(Score::new(f64::NEG_INFINITY).unwrap()),
    ]
}

fn name() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(
        prop_oneof![Just(0_u8), Just(b'a'), Just(b'b'), Just(0xff)],
        0..3,
    )
}

fn bound() -> impl Strategy<Value = Bound<Score>> {
    prop_oneof![
        Just(Bound::Unbounded),
        score().prop_map(Bound::Included),
        score().prop_map(Bound::Excluded),
    ]
}

fn place() -> impl Strategy<Value = Place> {
    prop_oneof![
        (0_u64..8).prop_map(Place::Ahead),
        (0_u64..8).prop_map(Place::Behind)
    ]
}

fn ask() -> impl Strategy<Value = Ask> {
    prop_oneof![
        (
            bound(),
            bound(),
            place(),
            place(),
            prop_oneof![Just(Order::Ascending), Just(Order::Descending)]
        )
            .prop_map(|(low, high, first, last, order)| Ask::Window {
                low,
                high,
                first,
                last,
                order
            }),
        (bound(), bound()).prop_map(|(low, high)| Ask::Count { low, high }),
        name().prop_map(Ask::Rank),
    ]
}

proptest! {
    #[test]
    fn rankings_read_as_redis_answers(
        members in proptest::collection::btree_map(name(), score(), 0..8),
        asks in proptest::collection::vec(ask(), 1..8),
    ) {
        let set = Scores::new("z");
        let keys = kept(&set, &members);
        let state = state(&keys);
        for ask in asks {
            let expected = modelled(&members, &ask);
            let ranking = Ranking::new(set.clone(), ask);
            let Ok(counted) = ranking.read(&keys);
            prop_assert_eq!(&counted, &expected, "counted one by one");
            prop_assert_eq!(ranking.read(&state.latest()).unwrap(), expected, "down the tree");
        }
    }

    #[test]
    fn rankings_and_what_they_find_roundtrip(
        ask in ask(),
        refused in proptest::collection::vec(name(), 0..3),
        members in proptest::collection::vec((name(), score()), 0..4),
        count in any::<u64>(),
    ) {
        let ranking = Ranking::new(Scores::new("z"), ask).refusing(refused.clone());
        let mut out = Vec::new();
        ranking.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Ranking::decode(&mut reader), Ok(ranking));
        prop_assert_eq!(reader.finish(), Ok(()));
        let standing = members.first().map(|(_, score)| Standing { score: *score, rank: count, count });
        for ranked in [
            Ranked::Window(members),
            Ranked::Count(count),
            Ranked::Rank(standing),
            Ranked::Rank(None),
            Ranked::Refused(refused.concat()),
        ] {
            let mut found = Vec::new();
            ranked.encode(&mut found).unwrap();
            let mut back = Reader::new(&found);
            prop_assert_eq!(Ranked::decode(&mut back), Ok(ranked));
            prop_assert_eq!(back.finish(), Ok(()));
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        drop(Ranking::decode(&mut Reader::new(&bytes)));
        drop(Ranked::decode(&mut Reader::new(&bytes)));
    }
}

#[test]
fn a_name_that_holds_something_else_is_refused() {
    let set = Scores::new("z");
    let one = Score::new(1.0).unwrap();
    let mut keys = kept(&set, &BTreeMap::from([(b"a".to_vec(), one)]));
    let ranking = Ranking::new(set, Ask::Rank(b"a".to_vec())).refusing([b"s".to_vec()]);
    let Ok(found) = ranking.read(&keys);
    assert_eq!(
        found,
        Ranked::Rank(Some(Standing {
            score: one,
            rank: 0,
            count: 1
        }))
    );
    let _string = keys.insert(b"s".to_vec(), b"x".to_vec());
    let Ok(refused) = ranking.read(&keys);
    assert_eq!(refused, Ranked::Refused(b"s".to_vec()));
    assert_eq!(ranking.span(), (b"s".to_vec(), b"z\x01".to_vec()));
    assert_eq!(ranking.key(), b"z");
}

#[test]
fn a_standing_counts_from_either_end() {
    let standing = Standing {
        score: Score::new(1.0).unwrap(),
        rank: 1,
        count: 4,
    };
    assert_eq!(standing.rank(), 1);
    assert_eq!(standing.rank_falling(), 2);
    assert_eq!(standing.score(), Score::new(1.0).unwrap());
}

#[test]
fn names_the_keys_it_reads_one_by_one() {
    let set = Scores::new("a");
    let ranking = |ask| Ranking::new(set.clone(), ask).refusing([b"r".to_vec()]);
    let head = set.members().head().to_vec();
    let member = set.scored(b"m").key().to_vec();
    assert_eq!(
        ranking(Ask::Rank(b"m".to_vec())).named(),
        [head.clone(), b"r".to_vec(), member]
    );
    let count = Ask::Count {
        low: Bound::Unbounded,
        high: Bound::Unbounded,
    };
    assert_eq!(ranking(count).named(), [head, b"r".to_vec()]);
}
