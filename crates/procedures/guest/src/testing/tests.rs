use std::collections::BTreeMap;
use std::time::Duration;

use proptest::prelude::*;

use super::TestDb;
use crate::{Cell, Error, Map, Refusal, Scope, Set, Shared, Structure, Update, handling};

#[test]
fn a_call_that_fails_writes_nothing() {
    let views = Cell::<i64>::named("views");
    let mut db = TestDb::new();
    let added = db.update(|update| views.add(update, 2)).unwrap();
    let failed = db.update(|update| {
        let _sum = views.add(update, 3)?;
        Err::<(), _>(Error::from(Refusal::Overflow))
    });
    assert!(failed.is_err());
    assert_eq!(added, 2);
    assert_eq!(db.query(|query| views.get(query)).unwrap(), Some(2));
}

#[test]
fn a_call_that_only_reads_is_refused_a_write_and_so_is_none() {
    let refused = |refusal: Refusal| Err(Error::from(refusal).to_string());
    let map = Map::<u8, i64>::named("map");
    let write = || {
        handling()
            .put(&map, &1, &1)
            .map_err(|error| error.to_string())
    };
    let clear = || {
        let removed = handling().remove_range(&map, &.., 1);
        removed.map_err(|error| error.to_string())
    };
    let db = TestDb::new();
    assert_eq!(db.query(|_| write()), refused(Refusal::ReadOnly));
    assert_eq!(
        db.query(|_| clear()),
        Err(Error::from(Refusal::ReadOnly).to_string())
    );
    assert_eq!(write(), refused(Refusal::Undeclared));
}

#[test]
fn values_live_until_their_time_is_over() {
    let held = Cell::<i64>::named("held");
    let millis = Duration::from_millis;
    let mut db = TestDb::new();
    let get = |from: &TestDb| from.query(|query| (query.now(), held.get(query).unwrap()));
    db.advance(millis(5));
    let first = db.update(|update| held.set_expiring(update, &7, millis(50)));
    assert_eq!(first.unwrap(), None);
    db.advance(millis(49));
    let sum = db.update(|update| held.add(update, 1)).unwrap();
    assert_eq!((sum, get(&db)), (8, (54, Some(8))));
    db.advance(millis(1));
    assert_eq!(get(&db), (55, None));
    let old = db.update(|update| held.set(update, &4)).unwrap();
    assert_eq!((old, get(&db)), (None, (55, Some(4))));
    let taken = db.update(|update| held.take(update)).unwrap();
    assert_eq!((taken, get(&db)), (Some(4), (55, None)));
}

#[test]
fn an_add_refuses_what_is_no_integer_or_would_overflow() {
    let (text, count) = (Map::<u8, String>::named("n"), Map::<u8, i64>::named("n"));
    let mut db = TestDb::new();
    let mut add = |held: &str, by| {
        db.update(|update| {
            let _held = update.put(&text, &1, &held.to_owned())?;
            update.add(&count, &1, by)
        })
        .map_err(|error| error.to_string())
    };
    let refused = |refusal: Refusal| Err(Error::from(refusal).to_string());
    assert_eq!(add("x", 1), refused(Refusal::NotAnInteger));
    assert_eq!(add(&i64::MAX.to_string(), 1), refused(Refusal::Overflow));
    assert_eq!(add("-3", -4), Ok(-7));
}

#[test]
fn a_set_holds_each_thing_once_apart_for_each_key_and_place() {
    let likes = Set::<String>::named("likes");
    let post = likes.of("p1");
    let (ann, bob) = ("ann".to_owned(), "bob".to_owned());
    let mut db = TestDb::new();
    let inserted = db.update(|update| {
        let twice = [&bob, &ann, &bob].map(|each| post.insert(update, each));
        twice.into_iter().collect::<Result<Vec<_>, Error>>()
    });
    assert_eq!(inserted.unwrap(), [true, true, false]);
    db.query(|query| {
        assert!(post.contains(query, &bob).unwrap());
        assert!(!likes.of("p2").contains(query, &bob).unwrap());
        assert_eq!(
            post.range(query, &.., 9).unwrap(),
            [ann.clone(), bob.clone()]
        );
        assert_eq!(
            post.range_back(query, &.., 1).unwrap(),
            std::slice::from_ref(&bob)
        );
        let map = Map::<u8, i64>::named("map");
        assert_eq!(query.get(&Shared::of(&map), &1).unwrap(), None);
    });
    let removed = |update: &mut Update<'_>| {
        Ok::<_, Error>([post.remove(update, &bob)?, post.remove(update, &bob)?])
    };
    assert_eq!(db.update(removed).unwrap(), [true, false]);
    let mut clear = || db.update(|update| post.remove_range(update, &(ann.clone()..), 9));
    assert_eq!([clear().unwrap(), clear().unwrap()], [1, 0]);
}

#[test]
fn the_end_of_a_range_is_not_in_it_and_what_a_range_removes_ends_there_too() {
    let numbers = Set::<u8>::named("numbers");
    let said = TestDb::new().update(|update| {
        for number in 1..=3 {
            let _new = numbers.insert(update, &number)?;
        }
        let before = numbers.range(update, &..3, 9)?;
        let removed = numbers.remove_range(update, &..3, 9)?;
        Ok::<_, Error>((before, removed, numbers.range(update, &.., 9)?))
    });
    assert_eq!(said.unwrap(), (vec![1, 2], 2, vec![3]));
}

/// Players, best first.
struct Ranking {
    scores: Map<String, u64>,
    order: Map<(u64, String), ()>,
}

impl Structure for Ranking {
    const KIND: &'static str = "ranking";

    fn within(scope: &Scope) -> Self {
        Self {
            scores: scope.map("scores"),
            order: scope.map("order"),
        }
    }
}

impl Ranking {
    fn set(&self, update: &mut Update<'_>, name: &str, score: u64) -> Result<(), Error> {
        let name = name.to_owned();
        if let Some(old) = update.put(&self.scores, &name, &score)? {
            let _held = update.remove(&self.order, &(old, name.clone()))?;
        }
        let _held = update.put(&self.order, &(score, name), &())?;
        Ok(())
    }

    fn best(&self, update: &Update<'_>) -> Result<Option<String>, Error> {
        Ok(update.last(&self.order)?.map(|((_, name), ())| name))
    }
}

#[test]
fn a_structure_of_an_apps_own_keeps_one_of_each_scope() {
    let game = Ranking::over(Scope::named("game"));
    let lobby = Ranking::over(Scope::named("game").of("lobby"));
    let best = TestDb::new().update(|update| {
        game.set(update, "ann", 30)?;
        game.set(update, "bob", 20)?;
        game.set(update, "ann", 10)?;
        lobby.set(update, "cat", 1)?;
        Ok::<_, Error>((game.best(update)?, lobby.best(update)?))
    });
    let named = |name: &str| Some(name.to_owned());
    assert_eq!(best.unwrap(), (named("bob"), named("cat")));
}

/// What a test does to a map.
#[derive(Debug, Clone)]
enum Step {
    Put(u8, u8),
    PopFirst,
    PopLast,
    RemoveFrom(u8, u32),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        3 => (0..12_u8, any::<u8>()).prop_map(|(key, value)| Step::Put(key, value)),
        1 => Just(Step::PopFirst),
        1 => Just(Step::PopLast),
        1 => (0..12_u8, 0..4_u32).prop_map(|(key, limit)| Step::RemoveFrom(key, limit)),
    ];
    prop::collection::vec(step, 0..60)
}

/// Does `step` to `map`, and the same to `model`, and compares what it said.
fn does(update: &mut Update<'_>, map: &Map<u8, u8>, model: &mut BTreeMap<u8, u8>, step: &Step) {
    match *step {
        Step::Put(key, value) => {
            assert_eq!(
                update.put(map, &key, &value).unwrap(),
                model.insert(key, value)
            );
        }
        Step::PopFirst => assert_eq!(update.pop_first(map).unwrap(), model.pop_first()),
        Step::PopLast => assert_eq!(update.pop_last(map).unwrap(), model.pop_last()),
        Step::RemoveFrom(from, limit) => {
            let gone: Vec<u8> = model
                .range(from..)
                .map(|(key, _)| *key)
                .take(usize::try_from(limit).unwrap())
                .collect();
            model.retain(|key, _| !gone.contains(key));
            let removed = update.remove_range(map, &(from..), limit).unwrap();
            assert_eq!(usize::try_from(removed).unwrap(), gone.len());
        }
    }
    let all: Vec<_> = model.iter().map(|(key, value)| (*key, *value)).collect();
    assert_eq!(update.range(map, &.., 99).unwrap(), all);
    assert_eq!(update.first(map).unwrap(), all.first().copied());
    assert_eq!(update.last(map).unwrap(), all.last().copied());
}

proptest! {
    #[test]
    fn a_map_does_what_a_sorted_map_does(steps in steps()) {
        let (map, mut model) = (Map::named("map"), BTreeMap::new());
        let done = TestDb::new().update(|update| {
            for step in &steps {
                does(update, &map, &mut model, step);
            }
            Ok::<_, Error>(())
        });
        prop_assert!(done.is_ok());
    }
}
