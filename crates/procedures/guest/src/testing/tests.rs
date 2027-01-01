use std::collections::BTreeMap;
use std::time::Duration;

use proptest::prelude::*;

use super::TestDb;
use crate::{
    Cell, Error, Map, NotGiven, Refusal, Scope, Set, Shared, Structure, Update, Word, handling,
};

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

//= docs/app-data.md#values-that-expire
//# After that time the key holds nothing
//= docs/app-data.md#test-without-a-node
//# Its clock stands still until the test moves it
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

//= docs/app-data.md#set
//# each post has a set of its own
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
    //= docs/app-data.md#map
    //# A map is sorted by its keys, so it also gives its two ends and clears
    //# a part of itself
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

#[test]
fn a_cell_and_a_map_of_a_scope_change_their_formats_wherever_they_lie() {
    let first = Cell::<u32>::named("open");
    let waits = Scope::named("game").of("lobby").map::<u8, u32>("waits");
    let mut db = TestDb::new();
    let held = db.update(|update| {
        let held = first.of("lobby").set(update, &3)?;
        Ok::<_, Error>((held, update.put(&waits, &1, &4)?))
    });
    assert_eq!(held.unwrap(), (None, None));

    let more = |seconds| u64::from(seconds) * 1000;
    let open = first.change_for_good(2, more);
    let waits = waits.change_for_good(3, more);
    let read = |from: &TestDb| {
        from.query(|query| {
            let room = open.of("lobby").get(query)?;
            Ok::<_, Error>((room, query.range(&waits, &.., 9)?))
        })
        .unwrap()
    };
    assert_eq!(read(&db), (Some(3000), vec![(1, 4000)]));
    let was = db.update(|update| {
        let _held = update.put(&waits, &2, &5)?;
        open.of("lobby").set(update, &7)
    });
    assert_eq!(was.unwrap(), Some(3000));
    assert_eq!(read(&db), (Some(7), vec![(1, 4000), (2, 5)]));

    let settled = Cell::<u64>::named("open").settled(2);
    let get = |cell: &Cell<u64>| db.query(|query| cell.get(query));
    assert_eq!(get(&settled.of("lobby")).unwrap(), Some(7));
    assert!(get(&Cell::named("open").of("lobby")).is_err());
    let back = Cell::<u32>::named("shut")
        .change(2, more, |ms| u32::try_from(ms / 1000).unwrap_or(u32::MAX))
        .in_plot(&7_u8);
    let kept = db.update(|update| {
        let _held = back.set(update, &2000)?;
        back.get(update)
    });
    assert_eq!(kept.unwrap(), Some(2000));
}

#[test]
fn an_app_gives_a_word_and_takes_it_back_for_good() {
    let hour = Duration::from_secs(3_600);
    let word = |person| Word {
        audience: "7".to_owned(),
        person: [person; 32],
        key: b"key".to_vec(),
        until: hour,
    };
    let mut db = TestDb::new();
    let id = db.update(|update| word(1).give(update)).unwrap();
    assert_eq!(db.update(|update| word(1).give(update)), Ok(id));
    assert_ne!(db.update(|update| word(2).give(update)), Ok(id));
    assert_eq!(db.update(|update| id.withdraw(update)), Ok(true));
    assert_eq!(db.update(|update| id.withdraw(update)), Ok(false));
    let again = db.update(|update| word(1).give(update));
    assert_eq!(again, Err(NotGiven::Withdrawn));
    db.advance(hour);
    let late = db.update(|update| word(1).give(update));
    assert_eq!(late, Err(NotGiven::Untimely));
    let lasting = Word {
        until: 50 * hour,
        ..word(1)
    };
    let long = db.update(|update| lasting.give(update));
    assert_eq!(long, Err(NotGiven::Untimely));
}
