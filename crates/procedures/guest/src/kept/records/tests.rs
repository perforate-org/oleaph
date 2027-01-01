use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Duration;

use oleaph_data::{Format, Formats, Malformed, Path, Standard, TOGETHER, unmarked};
use proptest::prelude::*;

use super::page::{Page, ROOM};
use super::{Adding, Records, Slot, between};
use crate::call::Call;
use crate::card::Card;
use crate::testing::TestDb;
use crate::{Error, Journal, Migrations, Queue};

/// The numbers of no record.
const NONE: [u64; 0] = [];

fn journal() -> Journal<Vec<u8>> {
    Journal::named("j")
}

fn queue() -> Queue<Vec<u8>> {
    Queue::named("q")
}

fn numbers<V>(read: Result<Vec<(u64, V)>, Error>) -> Vec<u64> {
    let read = read.unwrap();
    read.into_iter().map(|(number, _)| number).collect()
}

/// How many keys there are.
fn keys(db: &TestDb) -> usize {
    let every = oleaph_data::Map::<oleaph_data::Raw, Vec<u8>>::whole();
    db.query(|query| query.range(&every, &.., 9_999))
        .unwrap()
        .len()
}

//= docs/app-data.md#journal
//# A number is never used again
#[test]
fn a_journal_numbers_what_it_is_given() {
    let mut db = TestDb::new();
    let journal = Journal::<String>::named("j");
    let said = |text: &str| text.to_owned();
    assert_eq!(db.update(|to| journal.append(to, &said("a"))), Ok(0));
    let more = [said("b"), said(""), said("d")];
    assert_eq!(db.update(|to| journal.extend(to, &more)), Ok(1..4));
    assert_eq!(db.update(|to| journal.extend(to, &[])), Ok(4..4));
    db.query(|query| {
        assert_eq!(journal.get(query, 2), Ok(Some(said(""))));
        assert_eq!(journal.get(query, 4), Ok(None));
        let last = vec![(2, said("")), (3, said("d"))];
        assert_eq!(journal.last(query, 2), Ok(last));
        assert_eq!(numbers(journal.last(query, 9)), [0, 1, 2, 3]);
        assert_eq!(numbers(journal.last(query, 0)), NONE);
        assert_eq!(numbers(journal.range(query, &(1..), 2)), [1, 2]);
        assert_eq!(numbers(journal.range(query, &(1..3), 9)), [1, 2]);
        assert_eq!(numbers(journal.range(query, &(1..=3), 9)), [1, 2, 3]);
        assert_eq!(numbers(journal.range(query, &.., 0)), NONE);
        assert_eq!(numbers(journal.range_back(query, &(..3), 2)), [2, 1]);
        assert_eq!(numbers(journal.range_back(query, &.., 9)), [3, 2, 1, 0]);
        assert_eq!(numbers(journal.range_back(query, &(3..), 9)), [3]);
        assert_eq!(numbers(journal.of("r").last(query, 9)), NONE, "another");
    });
    db.update(|to| journal.clear(to)).unwrap();
    assert_eq!(numbers(db.query(|query| journal.last(query, 9))), NONE);
    assert_eq!(db.update(|to| journal.append(to, &said("e"))), Ok(4));
    assert_eq!(numbers(db.query(|query| journal.range(query, &.., 9))), [4]);
}

#[test]
fn a_record_is_found_by_its_number_wherever_it_lies() {
    let mut db = TestDb::new();
    // Many small ones, some that run over pages, and then small ones again.
    let long = |at: usize| match at % 1_000 {
        500..510 => 9_000,
        _ => at % 7,
    };
    let values: Vec<Vec<u8>> = (0..5_000_usize)
        .map(|at| vec![at.to_le_bytes()[0]; long(at)])
        .collect();
    for part in values.chunks(700) {
        let _numbers = db.update(|to| journal().extend(to, part)).unwrap();
    }
    db.query(|query| {
        for (number, value) in (0..).zip(&values) {
            let got = journal().get(query, number).unwrap();
            assert_eq!(got.as_ref(), Some(value), "{number}");
        }
        let all = journal().range(query, &.., u32::MAX).unwrap();
        assert!(all.iter().map(|(_, value)| value).eq(&values));
    });
}

#[test]
fn the_page_is_found_that_a_record_begins_in() {
    let mut db = TestDb::new();
    // Every tenth runs over pages in which no other begins.
    let long = |at: usize| if at % 10 == 3 { 20_000 } else { 300 };
    let values: Vec<Vec<u8>> = (0..100_usize).map(|at| vec![1; long(at)]).collect();
    let _numbers = db.update(|to| journal().extend(to, &values)).unwrap();
    let records = Records::<Vec<u8>>::of(Path::named("j").holding(Standard::Journal));
    let held = db.query(|_| {
        let state = records.state().unwrap();
        let pages = state.pages.clone().map(|at| records.page(at).unwrap());
        let begun: Vec<_> = pages.map(|page| page.unwrap().next()).collect();
        for number in 0..100 {
            let page = begun.partition_point(|next| *next <= number);
            let found = records.find(state.pages.clone(), state.next, number);
            assert_eq!(found.map(usize::try_from), Ok(Ok(page)), "{number}");
        }
        records.living(&state.pages)
    });
    assert_eq!(held, Ok(0));
    let journal = journal().max_len(20);
    let _more = db.update(|to| journal.extend(to, &values[..10])).unwrap();
    db.query(|_| {
        let state = records.state().unwrap();
        assert!(state.pages.start > 1, "{state:?}");
        assert_eq!(records.living(&(0..state.pages.end)), Ok(state.pages.start));
        assert_eq!(records.living(&(0..2)), Ok(2), "none is left");
    });
}

//= docs/app-data.md#journal
//# It keeps every record, or the last `maxLength` (`max_len`), or each for
//# `maxAge` milliseconds
#[test]
fn a_journal_keeps_as_many_as_it_is_told() {
    let mut db = TestDb::new();
    let journal = journal().max_len(50).of("each keeps so many");
    for _ in 0..100 {
        let _numbers = db
            .update(|to| journal.extend(to, &vec![vec![1; 100]; 20]))
            .unwrap();
    }
    db.query(|query| {
        assert_eq!(
            numbers(journal.range(query, &.., 999)),
            (1_950..2_000).collect::<Vec<_>>()
        );
        assert_eq!(journal.get(query, 1_949), Ok(None));
    });
    assert!(keys(&db) <= 4, "two pages of them, one more and the state");
    let more = journal.max_len(10);
    assert_eq!(db.query(|query| more.last(query, 99)).unwrap().len(), 10);
}

#[test]
fn a_journal_told_to_keep_less_shrinks_as_it_is_written() {
    let mut db = TestDb::new();
    let _numbers = db
        .update(|to| journal().extend(to, &vec![vec![1; 4_066]; 200]))
        .unwrap();
    assert!(keys(&db) > 200);
    for _ in 0..4 {
        let _number = db
            .update(|to| journal().max_len(1).append(to, &vec![1; 4_066]))
            .unwrap();
    }
    assert!(keys(&db) <= 4, "{}", keys(&db));
}

//= docs/app-data.md#journal
//# It keeps every record, or the last `maxLength` (`max_len`), or each for
//# `maxAge` milliseconds
#[test]
fn a_journal_keeps_each_as_long_as_it_is_told() {
    let mut db = TestDb::new();
    let journal = journal().max_age(Duration::from_millis(100));
    let put = |to: &mut TestDb, len| to.update(|to| journal.append(to, &vec![1; len])).unwrap();
    assert_eq!(put(&mut db, 5), 0);
    db.advance(Duration::from_millis(60));
    assert_eq!(put(&mut db, 9_000), 1);
    let left = |held: &TestDb| numbers(held.query(|query| journal.range(query, &.., 9)));
    db.advance(Duration::from_millis(39));
    assert_eq!(left(&db), [0, 1]);
    db.advance(Duration::from_millis(1));
    assert_eq!(left(&db), [1], "each on its own, though in one page");
    db.advance(Duration::from_millis(60));
    assert_eq!(left(&db), NONE);
    assert_eq!(keys(&db), 1, "nothing but the number that is next");
    assert_eq!(put(&mut db, 5), 2, "which goes on");
    assert_eq!(left(&db), [2]);
    assert_eq!(
        db.query(|query| journal.get(query, 2)),
        Ok(Some(vec![1; 5]))
    );
}

#[test]
fn a_journal_told_an_age_later_lets_go_of_what_is_older() {
    let mut db = TestDb::new();
    let _numbers = db
        .update(|to| journal().extend(to, &vec![vec![1; 4_066]; 3]))
        .unwrap();
    db.advance(Duration::from_secs(9));
    let aged = journal().max_age(Duration::from_secs(1));
    assert_eq!(numbers(db.query(|query| aged.last(query, 9))), NONE);
    let _number = db.update(|to| aged.append(to, &vec![2; 4_066])).unwrap();
    assert_eq!(numbers(db.query(|query| aged.last(query, 9))), [3]);
    assert!(keys(&db) <= 4, "{}", keys(&db));
}

//= docs/app-data.md#queue
//# Values leave in the order they came.
#[test]
fn a_queue_gives_back_in_order() {
    let mut db = TestDb::new();
    let queue = Queue::<String>::named("q");
    let said = |text: &str| text.to_owned();
    assert_eq!(db.update(|to| queue.pop(to)), Ok(None));
    assert_eq!(keys(&db), 0, "nothing is written for it");
    db.update(|to| queue.push(to, &said("a"))).unwrap();
    db.update(|to| queue.extend(to, &[said("b"), said("c"), said("d")]))
        .unwrap();
    assert_eq!(
        db.query(|query| (queue.len(query), queue.peek(query))),
        (Ok(4), Ok(Some(said("a"))))
    );
    assert_eq!(db.update(|to| queue.pop(to)), Ok(Some(said("a"))));
    assert_eq!(
        db.update(|to| queue.pop_many(to, 2)),
        Ok(vec![said("b"), said("c")])
    );
    assert_eq!(db.query(|query| queue.is_empty(query)), Ok(false));
    assert_eq!(db.update(|to| queue.pop_many(to, 9)), Ok(vec![said("d")]));
    assert_eq!(
        db.query(|query| (queue.is_empty(query), queue.peek(query))),
        (Ok(true), Ok(None))
    );
    assert_eq!(keys(&db), 0, "an empty one takes no space");
    db.update(|to| queue.push(to, &said("e"))).unwrap();
    db.update(|to| queue.clear(to)).unwrap();
    assert_eq!(db.update(|to| queue.pop(to)), Ok(None));
}

#[test]
fn journals_and_queues_of_other_keys_and_plots_are_apart() {
    let mut db = TestDb::new();
    let _number = db
        .update(|to| journal().of(&1).append(to, &vec![]))
        .unwrap();
    db.update(|to| queue().in_plot(&1_u8).push(to, &vec![]))
        .unwrap();
    db.query(|query| {
        assert_eq!(numbers(journal().last(query, 9)), NONE);
        assert_eq!(numbers(journal().in_plot(&1_u8).last(query, 9)), NONE);
        assert_eq!(numbers(journal().of(&1).last(query, 9)), [0]);
        assert_eq!(queue().len(query), Ok(0));
        assert_eq!(queue().of(&1).len(query), Ok(0));
        assert_eq!(queue().in_plot(&1_u8).len(query), Ok(1));
    });
}

#[test]
fn a_page_is_guessed_from_the_number() {
    assert_eq!(between((0, 0), (10, 1_000), 0), 0);
    assert_eq!(between((0, 0), (10, 1_000), 550), 5);
    assert_eq!(between((4, 400), (10, 1_000), 650), 6);
    assert_eq!(between((4, 400), (10, 400), 400), 4);
}

#[test]
fn nothing_is_left_of_what_was_removed() {
    let mut db = TestDb::new();
    let (journal, queue) = (journal().max_len(9), queue());
    for _ in 0..2 {
        let first = db.update(|to| {
            queue.extend(to, &vec![vec![1; 3_000]; 5])?;
            let _numbers = journal.extend(to, &vec![vec![1; 3_000]; 5])?;
            journal.append(to, &vec![2])
        });
        assert_eq!(first.unwrap(), 5, "they are counted anew");
        db.update(|to| journal.remove(to)).unwrap();
        db.update(|to| queue.clear(to)).unwrap();
        assert_eq!(keys(&db), 0);
        assert_eq!(db.query(|query| queue.len(query)).unwrap(), 0);
    }
}

/// What is done to a queue: values of these lengths added, or so many taken.
#[derive(Debug, Clone)]
enum Step {
    Push(Vec<usize>),
    Pop(u32),
}

fn step() -> impl Strategy<Value = Step> {
    let len = prop_oneof![8 => 0..60_usize, 1 => 3_900..9_000_usize];
    prop_oneof![
        prop::collection::vec(len, 0..60).prop_map(Step::Push),
        (0..70_u32).prop_map(Step::Pop),
    ]
}

proptest! {
    #[test]
    fn a_queue_is_one(steps in prop::collection::vec(step(), 0..40)) {
        let (mut db, mut model, mut each) = (TestDb::new(), VecDeque::new(), 0_u8);
        for step in steps {
            match step {
                Step::Push(lens) => {
                    let mut value = |len| { each = each.wrapping_add(1); vec![each; len] };
                    let values: Vec<_> = lens.into_iter().map(&mut value).collect();
                    db.update(|to| queue().extend(to, &values)).unwrap();
                    model.extend(values);
                }
                Step::Pop(limit) => {
                    let taken = db.update(|to| queue().pop_many(to, limit)).unwrap();
                    let len = model.len().min(usize::try_from(limit).unwrap());
                    prop_assert_eq!(taken, model.drain(..len).collect::<Vec<_>>());
                }
            }
            let (len, first) = db.query(|query| (queue().len(query), queue().peek(query)));
            prop_assert_eq!(len.unwrap(), u64::try_from(model.len()).unwrap());
            prop_assert_eq!(first.unwrap(), model.front().cloned());
        }
    }

    #[test]
    fn a_journal_is_its_records(
        steps in prop::collection::vec(prop::collection::vec(0..300_usize, 0..40), 0..20),
        (from, limit, keeps) in (0..500_u64, 0..90_u32, 1..400_u64),
    ) {
        let (mut db, mut model) = (TestDb::new(), Vec::new());
        let journal = journal().max_len(keeps);
        for lens in steps {
            let values: Vec<_> = lens.into_iter().map(|len| vec![1; len]).collect();
            let _numbers = db.update(|to| journal.extend(to, &values)).unwrap();
            model.extend((u64::try_from(model.len()).unwrap()..).zip(values));
        }
        let len = u64::try_from(model.len()).unwrap();
        let first = from.max(len.saturating_sub(keeps));
        let size = usize::try_from(limit).unwrap();
        let after = model.iter().filter(|(number, _)| *number >= first).cloned();
        let read = db.query(|query| journal.range(query, &(from..), limit)).unwrap();
        prop_assert_eq!(read, after.clone().take(size).collect::<Vec<_>>());
        let back = db.query(|query| journal.range_back(query, &(from..), limit)).unwrap();
        prop_assert_eq!(back, after.rev().take(size).collect::<Vec<_>>());
    }
}

/// What a record is since the change 2, and until 3: longer, by as much.
fn long(short: String) -> Vec<u8> {
    short.into_bytes().repeat(3)
}

fn short(long: &[u8]) -> String {
    let third = long.len().div_euclid(3);
    String::from_utf8(long[..third].to_vec()).unwrap()
}

fn changed_journal() -> Journal<String> {
    Journal::<String>::named("j")
        .change(2, long, |after| short(after))
        .change(3, |before| short(&before), |after| long(after.clone()))
}

fn changed_queue() -> Queue<String> {
    Queue::<String>::named("q")
        .change(2, long, |after| short(after))
        .change(3, |before| short(&before), |after| long(after.clone()))
}

fn changes() -> Migrations {
    Migrations::new()
        .of(&changed_journal())
        .of(&changed_queue())
}

/// Has the app rewrite some of the values that are in another format than
/// `writing`, the first ones, as the database does.
fn migrate(db: &mut TestDb, changes: &impl Fn() -> Migrations, writing: u32, most: usize) -> usize {
    db.write_in(Some(writing));
    let every = oleaph_data::Map::<oleaph_data::Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 9_999)).unwrap();
    let card = Card::__into_inner(changes().__cards(Vec::new()).pop().unwrap());
    let formats: Formats = card.description.parse().unwrap();
    let is_old = |key: &[u8], value: &[u8]| {
        let due = formats.of_value(key, Format::new(writing)).unwrap();
        unmarked(value).unwrap().0 != due
    };
    let old = kept.into_iter();
    let old = old.filter(|(key, value)| is_old(key.as_bytes(), value));
    let old: Vec<_> = old.take(most).collect();
    let args = old
        .iter()
        .flat_map(|(key, value)| [key.as_bytes().to_vec(), value.clone()]);
    let call = Call::__new("oleaph:migrate".to_owned(), Vec::new(), args.collect());
    let none = db.update(|_| changes().__call(call, |_| Ok(Vec::new())));
    assert_eq!(none, Ok(Vec::new()));
    for (key, _) in &old {
        let now = db.query(|query| query.get(&every, key)).unwrap();
        assert!(now.is_none_or(|value| !is_old(key.as_bytes(), &value)));
    }
    old.len()
}

/// What is done to records whose format changes meanwhile.
#[derive(Debug, Clone)]
enum Turn {
    Add(Vec<usize>),
    Pop(u32),
    /// Has the app write this format from now on, and rewrite so many values.
    Write(u32, usize),
}

fn turn() -> impl Strategy<Value = Turn> {
    let len = prop_oneof![20 => 0..90_usize, 2 => 1_000..13_000_usize];
    prop_oneof![
        3 => prop::collection::vec(len, 0..60).prop_map(Turn::Add),
        2 => (0..70_u32).prop_map(Turn::Pop),
        3 => (1..4_u32, 0..9_usize).prop_map(|(writing, most)| Turn::Write(writing, most)),
    ]
}

proptest! {
    //= docs/apps.md#change-the-data-an-app-keeps
    //# A record of a journal or a queue keeps its number.
    #[test]
    fn records_stay_what_they_are_as_their_format_changes(
        turns in prop::collection::vec(turn(), 0..40),
    ) {
        let (mut db, mut each) = (TestDb::new(), 0..);
        let (journal, queue) = (changed_journal(), changed_queue());
        let (mut all, mut line) = (Vec::new(), VecDeque::new());
        for turn in turns {
            db.advance(Duration::from_millis(3));
            match turn {
                Turn::Add(lens) => {
                    let values = lens.into_iter().map(|len| {
                        format!("{:0>len$}", each.next().unwrap())
                    });
                    let values: Vec<_> = values.collect();
                    db.update(|to| {
                        let _numbers = journal.extend(to, &values)?;
                        queue.extend(to, &values)
                    }).unwrap();
                    line.extend(values.iter().cloned());
                    all.extend(values);
                }
                Turn::Pop(limit) => {
                    let taken = db.update(|to| queue.pop_many(to, limit)).unwrap();
                    let len = line.len().min(usize::try_from(limit).unwrap());
                    prop_assert_eq!(taken, line.drain(..len).collect::<Vec<_>>());
                }
                Turn::Write(writing, most) => {
                    let _rewritten = migrate(&mut db, &changes, writing, most);
                }
            }
            db.query(|query| {
                prop_assert_eq!(queue.peek(query).unwrap(), line.front().cloned());
                prop_assert_eq!(queue.len(query).unwrap(), u64::try_from(line.len()).unwrap());
                let read = journal.range(query, &.., u32::MAX).unwrap();
                prop_assert_eq!(read, (0..).zip(all.iter().cloned()).collect::<Vec<_>>());
                for (number, value) in (0..).zip(&all).step_by(17) {
                    let one = journal.get(query, number).unwrap();
                    prop_assert_eq!(one.as_ref(), Some(value));
                }
                Ok(())
            })?;
        }
        for writing in [3, 1] {
            let _all = migrate(&mut db, &changes, writing, usize::MAX);
            prop_assert_eq!(migrate(&mut db, &changes, writing, usize::MAX), 0, "once is enough");
        }
        // An app that knows no change reads them again.
        let first = Journal::<String>::named("j");
        let read = db.query(|query| first.range(query, &.., u32::MAX)).unwrap();
        prop_assert_eq!(read.into_iter().map(|(_, value)| value).collect::<Vec<_>>(), all);
        let unchanged = Queue::<String>::named("q");
        let taken = db.update(|to| unchanged.pop_many(to, u32::MAX)).unwrap();
        prop_assert_eq!(taken, Vec::from(line));
    }
}

#[test]
fn rewritten_records_tell_when_they_came_and_pages_grow_evenly() {
    let mut db = TestDb::new();
    let lens = [10, 9_000, 20, 30];
    for len in lens {
        db.advance(Duration::from_secs(1));
        db.write_in(Some(1));
        let value = "a".repeat(len);
        let _number = db
            .update(|to| changed_journal().append(to, &value))
            .unwrap();
    }
    let _all = migrate(&mut db, &changes, 2, usize::MAX);
    let every = oleaph_data::Map::<oleaph_data::Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 99)).unwrap();
    let kept: Vec<_> = kept.iter().map(|(_, kept)| kept.len()).collect();
    assert_eq!(kept.len(), 4, "the pages that there were: {kept:?}");
    assert!(kept.iter().all(|len| *len < 3 * 4_096 + 99), "{kept:?}");
    let young = changed_journal().max_age(Duration::from_millis(2_500));
    let left = db.query(|query| numbers(young.range(query, &.., 9)));
    assert_eq!(left, [1, 2, 3], "the first is too old");
}

#[test]
fn nothing_from_before_a_settled_change_is_read() {
    let mut db = TestDb::new();
    db.update(|update| {
        let _first = journal().append(update, &b"a".to_vec())?;
        queue().push(update, &b"a".to_vec())
    })
    .unwrap();
    let unknown = Error::from(Malformed::Format(Format::FIRST));
    db.query(|query| {
        assert_eq!(journal().get(query, 0), Ok(Some(b"a".to_vec())));
        assert_eq!(journal().settled(2).get(query, 0), Err(unknown));
        assert_eq!(queue().peek(query), Ok(Some(b"a".to_vec())));
        assert_eq!(queue().settled(2).peek(query), Err(unknown));
    });
}

#[test]
fn a_record_begins_where_its_end_lies_with_it() {
    let begins = |at: u32, len: usize| {
        let adding = Adding::new(at, Page::new(Format::FIRST, 0));
        adding.begins(len, 0)
    };
    let last = TOGETHER - 1;
    assert_eq!(begins(last, 1_000), Ok(last));
    assert_eq!(begins(last, ROOM + 1), Ok(TOGETHER));
    assert_eq!(begins(last - 1, ROOM + 1), Ok(last - 1));
    assert_eq!(begins(last - 1, 2 * ROOM + 1), Ok(TOGETHER));
}

#[test]
fn a_page_in_which_nothing_lies_is_not_kept() {
    let mut adding = Adding::new(TOGETHER - 1, Page::new(Format::FIRST, 0));
    adding.add(&vec![1; ROOM + 1], 0).unwrap();
    let (end, written) = adding.ended().unwrap();
    assert_eq!(end, TOGETHER + 2);
    let slots: Vec<_> = written.into_iter().map(|(slot, _)| slot).collect();
    assert_eq!(slots, [Slot::Page(TOGETHER), Slot::Page(TOGETHER + 1)]);
}

#[test]
fn no_record_runs_over_pages_that_do_not_lie_together() {
    let mut db = TestDb::new();
    let long = |megabytes: usize| vec![1; megabytes << 20];
    // The third has no room left before where the first pages end.
    let values = [long(7), long(6), long(5), vec![2], long(12), vec![3]];
    for value in &values {
        let _number = db.update(|to| journal().append(to, value)).unwrap();
        db.update(|to| queue().push(to, value)).unwrap();
    }
    let records = Records::<Vec<u8>>::of(Path::named("j").holding(Standard::Journal));
    db.query(|query| {
        for (number, value) in (0..).zip(&values) {
            assert!(
                journal().get(query, number).unwrap().as_ref() == Some(value),
                "{number}"
            );
        }
        let state = records.state().unwrap();
        let first = |at| Ok(records.page(at)?.map(|page| page.start().number()));
        assert_eq!(first(TOGETHER), Ok::<_, Error>(Some(2)));
        assert_eq!(first(2 * TOGETHER), Ok(Some(4)));
        assert!(
            records.page(TOGETHER - 1).unwrap().is_none(),
            "nothing is there"
        );
        let (at, page) = records.next_page(TOGETHER - 1..state.pages.end).unwrap();
        let begins = page.map(|page| page.start().number());
        assert_eq!((at, begins), (TOGETHER, Some(2)), "the next that is there");
        assert!(state.pages.end > 2 * TOGETHER);
    });
    let taken = db.update(|to| queue().pop_many(to, 9)).unwrap();
    assert!(taken.iter().eq(&values), "too long to print");
    let whole = long(16);
    let refused = db.update(|to| journal().append(to, &whole));
    assert_eq!(refused, Err(Error::RecordTooLong));
}

/// The bytes `layout.json` gives for what is done as it says, which the SDKs of
/// the other languages lay out the same. A record is twice what it was since the
/// change 2, or 3 for the queue, and a step that `writes` a format has all that is kept written in it.
#[test]
fn records_lie_as_the_layout_says() {
    let layout: serde_json::Value = serde_json::from_str(include_str!("layout.json")).unwrap();
    let number = |value: &serde_json::Value| value.as_u64().unwrap();
    let mut each = 0;
    let mut value = |len: &serde_json::Value| {
        each += 1_u8;
        vec![each; 2 * usize::try_from(number(len)).unwrap()]
    };
    let twice = |before: Vec<u8>| before.repeat(2);
    let once = |after: &Vec<u8>| after[..after.len().div_euclid(2)].to_vec();
    let (journal, queue) = (
        journal().change(2, twice, once),
        queue().change(3, twice, once),
    );
    let changes = || Migrations::new().of(&journal).of(&queue);
    let mut db = TestDb::new();
    db.write_in(Some(1));
    for step in layout["steps"].as_array().unwrap() {
        db.advance(Duration::from_millis(number(&step["after"])));
        if let Some(writing) = step["writes"].as_u64() {
            let _rewritten = migrate(&mut db, &changes, u32::try_from(writing).unwrap(), 99);
        }
        let lens = step["append"].as_array().unwrap();
        let values: Vec<_> = lens.iter().map(&mut value).collect();
        let _taken = db
            .update(|to| {
                let _numbers = journal.extend(to, &values)?;
                queue.extend(to, &values)?;
                queue.pop_many(to, u32::try_from(number(&step["pop"])).unwrap())
            })
            .unwrap();
    }
    let hex = |bytes: &[u8]| {
        bytes.iter().fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
    };
    let every = oleaph_data::Map::<oleaph_data::Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 99)).unwrap();
    let kept: Vec<_> = kept
        .iter()
        .map(|(key, held)| {
            let head = held.get(..64).unwrap_or(held);
            serde_json::json!({
                "key": hex(key.as_bytes()),
                "length": held.len(),
                "head": hex(head),
                "sum": held.iter().map(|byte| u64::from(*byte)).sum::<u64>(),
            })
        })
        .collect();
    assert_eq!(serde_json::Value::from(kept), layout["keys"]);
}
