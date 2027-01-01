//! Structures of a type that changed.

use oleaph_data::{Format, KeyPart as _, KeyReader, Malformed, Map, Raw, unmarked};

use super::Structure;
use crate::call::Call;
use crate::card::Card;
use crate::kept::data::migrations::Migrations;
use crate::kept::scope::Scope;
use crate::testing::TestDb;
use crate::{Cell, Error, Failed, Journal, Queue, Set};

fn times(number: u64, by: u64) -> u64 {
    number.saturating_mul(by)
}

fn over(number: u64, by: u64) -> u64 {
    number.checked_div(by).unwrap_or_default()
}

/// Days in a row: in weeks, and then in days.
struct Streak(Cell<u64>);

impl Structure for Streak {
    const KIND: &'static str = "streak";
    const VERSION: u32 = 2;

    fn within(scope: &Scope) -> Self {
        let weeks = scope.cell::<u64>("days");
        Self(weeks.change(
            scope.number(2),
            |weeks| times(weeks, 7),
            |days| over(*days, 7),
        ))
    }

    fn migrations(&self, _scope: &Scope, all: Migrations) -> Migrations {
        all.of(&self.0)
    }
}

struct Ranking {
    scores: Map<String, u64>,
    order: Set<(u64, String)>,
    log: Journal<String>,
    streaks: Scope,
}

impl Structure for Ranking {
    const KIND: &'static str = "ranking";
    const VERSION: u32 = 4;

    fn within(scope: &Scope) -> Self {
        let scores = scope
            .map::<String, u64>("scores")
            .change(scope.number(2), |old| times(old, 10), |now| over(*now, 10))
            .change(
                scope.number(3),
                |old| times(old, 100),
                |now| over(*now, 100),
            )
            .revisit(scope.number(3));
        let log = scope.journal::<String>("log");
        Self {
            scores,
            order: scope.set("order"),
            log: log.change(
                scope.number(4),
                |name| name + "!",
                |said| said.trim_end_matches('!').to_owned(),
            ),
            streaks: scope.scope("streak").upgrade(scope.number(3), 2),
        }
    }

    fn migrations(&self, scope: &Scope, all: Migrations) -> Migrations {
        all.each(scope.number(3), &self.scores, |update, score| {
            let Self { order, .. } = Self::holding(score)?;
            let _new = order.insert(update, &(*score.value(), score.key().clone()))?;
            Ok(())
        })
        .of(&self.log)
        .of(&Streak::every(&self.streaks))
    }
}

fn game() -> Scope {
    Scope::named("game").upgrade(2, 2).upgrade(3, 4)
}

fn other() -> Scope {
    Scope::named("other").upgrade(4, 4)
}

fn changes() -> Migrations {
    Migrations::new()
        .of(&Ranking::every(&game().of("any").in_plot(&1_u8)))
        .of(&Ranking::every(&other()))
}

/// Every key there is, and the format of what it holds.
fn kept(db: &TestDb) -> Vec<(Vec<u8>, Vec<u8>, Format)> {
    let every = Map::<Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 999)).unwrap();
    let entry = |(key, value): (Raw, Vec<u8>)| {
        let format = unmarked(&value).unwrap().0;
        (key.as_bytes().to_vec(), value, format)
    };
    kept.into_iter().map(entry).collect()
}

/// Has the app rewrite all in the format `writing`, as the database does.
fn migrate(db: &mut TestDb, writing: u32) -> Result<Vec<u8>, Failed> {
    db.write_in(Some(writing));
    let entries = kept(db).into_iter().filter(|(.., format)| {
        let writing = Format::new(writing);
        *format < writing
    });
    let args = entries.flat_map(|(key, value, _)| [key, value]).collect();
    let call = Call::__new("oleaph:migrate".to_owned(), Vec::new(), args);
    db.update(|_| changes().__call(call, |_| Ok(Vec::new())))
}

//= docs/app-data.md#change-what-a-type-keeps
//# One migration changes the data of every room, and of every plot.
#[test]
fn each_part_of_a_structure_is_written_again_as_its_versions_say() {
    let mut db = TestDb::new();
    db.write_in(Some(1));
    let rooms = [
        game().of("hall"),
        game().of("bar"),
        game().in_plot(&7_u32),
        other(),
    ];
    let score = |at: usize| u64::try_from(at).unwrap().strict_add(1).strict_mul(1000);
    let ann = "ann".to_owned();
    for (at, room) in rooms.iter().enumerate() {
        let room = Ranking::over(room.clone());
        let wrote = db.update(|update| {
            let _none = update.put(&room.scores, &ann, &score(at))?;
            let _first = room.log.append(update, &"ann!".to_owned())?;
            Streak::over(room.streaks.of("ann")).0.set(update, &14)
        });
        assert_eq!(wrote, Ok(None));
    }
    let old = kept(&db);
    assert!(old.iter().all(|(.., format)| *format == Format::FIRST));
    for held in [b"1", b"4", b"2"] {
        assert!(old.iter().any(|(_, value, _)| value == held));
    }
    let same = |now: &TestDb| {
        for (at, room) in rooms.iter().enumerate() {
            let room = Ranking::over(room.clone());
            now.query(|query| {
                assert_eq!(query.get(&room.scores, &ann), Ok(Some(score(at))));
                assert_eq!(room.log.get(query, 0), Ok(Some("ann!".to_owned())));
                let streak = Streak::over(room.streaks.of("ann"));
                assert_eq!(streak.0.get(query), Ok(Some(14)));
            });
        }
    };
    same(&db);
    for writing in [2, 4] {
        assert_eq!(migrate(&mut db, writing), Ok(Vec::new()));
        same(&db);
    }
    for (at, room) in rooms.iter().enumerate() {
        let order = Ranking::over(room.clone()).order;
        let items = db.query(|query| order.range(query, &.., 9));
        assert_eq!(items, Ok(vec![(score(at), ann.clone())]), "of its own room");
    }
    let counted = [1, 2, 3, 4].map(|number| {
        let all = kept(&db).into_iter();
        all.filter(|(.., format)| *format == Format::new(number))
            .count()
    });
    assert_eq!(counted, [4, 0, 12, 4]);
}

fn said(changes: Migrations) -> String {
    let cards = changes.__cards(Vec::new()).into_iter();
    cards
        .map(|card| Card::__into_inner(card).description)
        .collect()
}

#[test]
fn an_app_says_what_the_versions_of_its_structures_are_to_it() {
    let said = said(changes());
    for (steps, count) in [(" 1 2 3\n", 1), (" 1 3\n", 2), (" 1 4\n", 3)] {
        assert_eq!(said.matches(steps).count(), count, "{steps}: {said}");
    }
}

/// One that never changed.
struct Plain;

impl Structure for Plain {
    const KIND: &'static str = "plain";

    fn within(_scope: &Scope) -> Self {
        Self
    }
}

#[test]
fn a_structure_that_never_changed_leaves_the_other_changes_as_they_are() {
    let with = changes().of(&Plain::every(&Scope::named("plain")));
    assert_eq!(said(with), said(changes()));
}

//= docs/app-data.md#change-what-a-type-keeps
//# An app that uses the new type and does not say `upgrade` is refused
#[test]
fn a_structure_that_is_not_brought_to_its_version_is_refused() {
    let wrongs = [
        (Scope::named("a"), "it says no upgrade to version 4"),
        (
            Scope::named("a").upgrade(2, 3),
            "it says no upgrade to version 4",
        ),
        (
            Scope::named("a").upgrade(2, 5),
            "there is no upgrade(2, 5) of it",
        ),
        (
            Scope::named("a").upgrade(1, 4),
            "there is no upgrade(1, 4) of it",
        ),
        (
            Scope::named("a").upgrade(2, 4).upgrade(3, 4),
            "there is no upgrade(3, 4) of it",
        ),
    ];
    for (scope, why) in wrongs {
        let changes = || Migrations::new().of(&Ranking::every(&scope));
        let why = format!("the scope of a structure of the kind ranking: {why}");
        assert_eq!(said(changes()), why);
        let call = Call::__new("buy".to_owned(), Vec::new(), Vec::new());
        let failed = changes().__call(call, |_| Ok(Vec::new())).unwrap_err();
        assert_eq!(failed.into_bytes(), why.into_bytes());
    }
}

/// One whose change takes what it visits to be another's.
struct Mistaken(Map<String, u64>);

impl Structure for Mistaken {
    const KIND: &'static str = "mistaken";
    const VERSION: u32 = 2;

    fn within(scope: &Scope) -> Self {
        Self(scope.map("scores").revisit(scope.number(2)))
    }

    fn migrations(&self, scope: &Scope, all: Migrations) -> Migrations {
        all.each(scope.number(2), &self.0, |_update, score| {
            let _its = Self::holding(score)?;
            let _another = Streak::holding(score)?;
            Ok(())
        })
    }
}

#[test]
fn what_is_visited_is_of_no_other_structure() {
    let scope = Scope::named("a").upgrade(2, 2);
    let of = Mistaken::over(scope.clone());
    let args = vec![of.0.key(&"ann".to_owned()), b"1".to_vec()];
    let call = Call::__new("oleaph:migrate".to_owned(), Vec::new(), args);
    let changes = Migrations::new().of(&Mistaken::every(&scope));
    let failed = changes.__call(call, |_| Ok(Vec::new())).unwrap_err();
    let why = Failed::from(Error::from(Malformed::Outside));
    assert_eq!(failed.into_bytes(), why.into_bytes());
}

#[test]
fn nothing_is_read_or_written_that_a_change_without_a_number_is_of() {
    let scope = Scope::named("a").upgrade(2, 2);
    assert_eq!([scope.number(2), scope.number(3)], [2, u32::MAX]);
    let unsaid = Error::from(Malformed::Unsaid);
    let mut db = TestDb::new();
    let room = Ranking::over(scope.clone());
    let wrote = db.update(|update| update.put(&room.scores, &"ann".to_owned(), &1));
    assert_eq!(wrote, Err(unsaid));
    let queue: Queue<u8> = scope.queue("q");
    let queue = queue.change(scope.number(3), |one| one, |one| *one);
    let pushed = db.update(|update| queue.push(update, &1));
    assert_eq!(pushed.err(), Some(unsaid));
    let volume = scope
        .volume("v")
        .rewrite(scope.number(3), |update, volume| {
            volume.write(update, 0, b"1")
        });
    let grown = db.update(|update| volume.grow(update, 1));
    assert_eq!(grown.err(), Some(unsaid));
}

#[test]
fn a_scope_is_told_with_its_upgrades() {
    let scope = game().of("hall");
    let mut told = Vec::new();
    scope.put(&mut told);
    let mut reader = KeyReader::new(&told);
    assert_eq!(Scope::read(&mut reader), Ok(scope));
    assert!(reader.is_done());
}
