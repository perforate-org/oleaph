use std::ops::Bound;

use super::{limited, place};
use crate::command::{
    Ask, Beat, Command, Order, Place, Reading, Score, Shown, Sorted, Tally, When,
};
use crate::frame::Request;
use crate::refusal::Refusal;

fn read(line: &str) -> Result<Command, Refusal> {
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    crate::read(Request::new(words))
}

fn bytes(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn score(value: f64) -> Score {
    Score::new(value).unwrap()
}

#[test]
fn zadd_reads_its_flags_then_its_pairs() {
    assert_eq!(
        read("ZADD z xx gt ch 1 a +inf b"),
        Ok(Command::Sorted(Sorted::Add {
            key: bytes("z"),
            pairs: vec![(score(1.0), bytes("a")), (score(f64::INFINITY), bytes("b"))],
            when: When::Present,
            beat: Beat::Higher,
            tally: Tally::Changed,
        }))
    );
    assert_eq!(
        read("ZADD z INCR LT -1.5 a"),
        Ok(Command::Sorted(Sorted::Incr {
            key: bytes("z"),
            member: bytes("a"),
            by: score(-1.5),
            when: When::Always,
            beat: Beat::Lower,
        }))
    );
    assert_eq!(read("ZADD z"), Err(Refusal::Arity("zadd")));
    assert_eq!(read("ZADD z NX"), Err(Refusal::Arity("zadd")));
    assert_eq!(
        read("ZADD z GT LT 1 a"),
        Err(Refusal::Exclusive("GT, LT, and/or NX"))
    );
    assert_eq!(read("ZADD z frob a"), Err(Refusal::NotFloat));
}

#[test]
fn ranges_read_their_options() {
    let window = |first, last, order| Ask::Window {
        low: Bound::Unbounded,
        high: Bound::Unbounded,
        first,
        last,
        order,
    };
    assert_eq!(
        read("ZRANGE z 0 -1 REV WITHSCORES"),
        Ok(Command::Sorted(Sorted::Read {
            key: bytes("z"),
            ask: window(Place::Ahead(0), Place::Behind(0), Order::Descending),
            reading: Reading::Window(Shown::Scores),
        }))
    );
    assert_eq!(
        read("ZREVRANGEBYSCORE z (5 1 LIMIT 2 3"),
        Ok(Command::Sorted(Sorted::Read {
            key: bytes("z"),
            ask: Ask::Window {
                low: Bound::Included(score(1.0)),
                high: Bound::Excluded(score(5.0)),
                first: Place::Ahead(2),
                last: Place::Ahead(4),
                order: Order::Descending,
            },
            reading: Reading::Window(Shown::Names),
        }))
    );
    assert_eq!(read("ZREVRANGE z 0 1 REV"), Err(Refusal::Syntax), "no REV");
    assert_eq!(read("ZRANGEBYSCORE z 0 1 BYSCORE"), Err(Refusal::Syntax));
    assert_eq!(read("ZRANGE z 0 1 LIMIT 1"), Err(Refusal::Syntax));
    assert_eq!(read("ZRANGE z a 1"), Err(Refusal::NotInteger));
    assert_eq!(read("ZRANK z a WITHSCORES"), Err(Refusal::Syntax));
    assert_eq!(read("ZRANK z a WITHSCORE x"), Err(Refusal::Arity("zrank")));
    assert_eq!(read("ZCOUNT z (a 1"), Err(Refusal::NotFloatBound));
}

#[test]
fn indexes_and_limits_name_places() {
    assert_eq!(place(0), Place::Ahead(0));
    assert_eq!(place(-1), Place::Behind(0));
    assert_eq!(
        place(i64::MIN),
        Place::Behind(u64::try_from(i64::MAX).unwrap())
    );
    assert_eq!(limited(None), (Place::Ahead(0), Place::Behind(0)));
    assert_eq!(limited(Some((1, -1))), (Place::Ahead(1), Place::Behind(0)));
    assert_eq!(limited(Some((1, 2))), (Place::Ahead(1), Place::Ahead(2)));
    let none = (Place::Ahead(1), Place::Ahead(0));
    assert_eq!(limited(Some((-1, 2))), none);
    assert_eq!(limited(Some((0, 0))), none);
    assert_eq!(
        limited(Some((i64::MAX, i64::MAX))),
        (
            Place::Ahead(u64::try_from(i64::MAX).unwrap()),
            Place::Ahead(u64::MAX - 2)
        )
    );
}
