use std::time::Duration;

use crate::command::{Blocking, Command, List, Many, Seek, Side, Taking, When};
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

#[test]
fn pushes_name_their_end_and_when() {
    for (line, side, when) in [
        ("LPUSH l a b", Side::Front, When::Always),
        ("rpush l a b", Side::Back, When::Always),
        ("LPUSHX l a b", Side::Front, When::Present),
        ("RPUSHX l a b", Side::Back, When::Present),
    ] {
        assert_eq!(
            read(line),
            Ok(Command::List(List::Push {
                key: bytes("l"),
                side,
                values: vec![bytes("a"), bytes("b")],
                when,
            })),
            "{line}"
        );
    }
    assert_eq!(read("LPUSH l"), Err(Refusal::Arity("lpush")));
}

#[test]
fn pops_take_one_or_a_count() {
    let pop = |side, count, take| {
        Ok(Command::List(List::Pop {
            key: bytes("l"),
            side,
            count,
            take,
        }))
    };
    assert_eq!(read("LPOP l"), pop(Side::Front, Many::One, 1));
    assert_eq!(read("RPOP l 3"), pop(Side::Back, Many::Many, 3));
    assert_eq!(read("RPOP l 0"), pop(Side::Back, Many::Many, 0));
    assert_eq!(read("LPOP l -1"), Err(Refusal::Positive));
    assert_eq!(read("LPOP l x"), Err(Refusal::NotInteger));
    assert_eq!(read("LPOP l 1 2"), Err(Refusal::Arity("lpop")));
}

#[test]
fn reads_name_their_indexes() {
    assert_eq!(read("LLEN l"), Ok(Command::List(List::Len(bytes("l")))));
    assert_eq!(
        read("LINDEX l -1"),
        Ok(Command::List(List::Range {
            key: bytes("l"),
            first: -1,
            last: -1,
            many: Many::One,
        }))
    );
    assert_eq!(
        read("LRANGE l 0 -1"),
        Ok(Command::List(List::Range {
            key: bytes("l"),
            first: 0,
            last: -1,
            many: Many::Many,
        }))
    );
    assert_eq!(read("LRANGE l 0"), Err(Refusal::Arity("lrange")));
    assert_eq!(read("LINDEX l x"), Err(Refusal::NotInteger));
}

#[test]
fn edits_read_their_arguments() {
    assert_eq!(
        read("LSET l -2 v"),
        Ok(Command::List(List::Set {
            key: bytes("l"),
            index: -2,
            value: bytes("v"),
        }))
    );
    for (word, side) in [("BEFORE", Side::Front), ("after", Side::Back)] {
        assert_eq!(
            read(&format!("LINSERT l {word} p v")),
            Ok(Command::List(List::Insert {
                key: bytes("l"),
                side,
                pivot: bytes("p"),
                value: bytes("v"),
            }))
        );
    }
    assert_eq!(read("LINSERT l beside p v"), Err(Refusal::Syntax));
    assert_eq!(
        read("LREM l -2 v"),
        Ok(Command::List(List::Rem {
            key: bytes("l"),
            count: -2,
            value: bytes("v"),
        }))
    );
    assert_eq!(
        read("LTRIM l 1 -1"),
        Ok(Command::List(List::Trim {
            key: bytes("l"),
            start: 1,
            stop: -1,
        }))
    );
}

#[test]
fn moves_name_both_ends() {
    let moved = |from, to| {
        Ok(Command::List(List::Move {
            source: bytes("a"),
            destination: bytes("b"),
            from,
            to,
        }))
    };
    assert_eq!(read("LMOVE a b LEFT right"), moved(Side::Front, Side::Back));
    assert_eq!(read("LMOVE a b right LEFT"), moved(Side::Back, Side::Front));
    assert_eq!(read("RPOPLPUSH a b"), moved(Side::Back, Side::Front));
    assert_eq!(read("LMOVE a b up LEFT"), Err(Refusal::Syntax));
    assert_eq!(read("LMOVE a b LEFT up"), Err(Refusal::Syntax));
}

#[test]
fn positions_read_their_options() {
    let pos = |rank, count, most| {
        Ok(Command::List(List::Pos {
            key: bytes("l"),
            value: bytes("v"),
            seek: Seek { rank, count, most },
        }))
    };
    assert_eq!(read("LPOS l v"), pos(1, None, 0));
    assert_eq!(
        read("LPOS l v RANK -2 COUNT 0 MAXLEN 9"),
        pos(-2, Some(0), 9)
    );
    assert_eq!(read("LPOS l v RANK 0"), Err(Refusal::Rank));
    assert_eq!(read("LPOS l v COUNT -1"), Err(Refusal::Negative("COUNT")));
    assert_eq!(read("LPOS l v MAXLEN -1"), Err(Refusal::Negative("MAXLEN")));
    assert_eq!(read("LPOS l v SIZE 1"), Err(Refusal::Syntax));
    assert_eq!(read("LPOS l v RANK"), Err(Refusal::Arity("lpos")));
}

#[test]
fn blocking_pops_read_their_keys_and_timeout() {
    let pop = |keys: &[&str], side, timeout| {
        Ok(Command::Blocking(Blocking {
            taking: Taking::Pop {
                keys: keys.iter().map(|key| bytes(key)).collect(),
                side,
            },
            timeout,
        }))
    };
    let half = Some(Duration::from_millis(500));
    assert_eq!(read("BLPOP a b 0.5"), pop(&["a", "b"], Side::Front, half));
    assert_eq!(read("BRPOP a 0"), pop(&["a"], Side::Back, None));
    assert_eq!(read("BLPOP a"), Err(Refusal::Arity("blpop")));
    assert_eq!(read("BLPOP a soon"), Err(Refusal::Timeout));
    assert_eq!(read("BLPOP a inf"), Err(Refusal::Timeout));
    assert_eq!(read("BLPOP a -1"), Err(Refusal::NegativeTimeout));
    let moved = |from, to, timeout| {
        Ok(Command::Blocking(Blocking {
            taking: Taking::Move {
                source: bytes("a"),
                destination: bytes("b"),
                from,
                to,
            },
            timeout,
        }))
    };
    let two = Some(Duration::from_secs(2));
    assert_eq!(
        read("BLMOVE a b LEFT RIGHT 2"),
        moved(Side::Front, Side::Back, two)
    );
    assert_eq!(
        read("BRPOPLPUSH a b 0"),
        moved(Side::Back, Side::Front, None)
    );
    assert_eq!(read("BLMOVE a b LEFT RIGHT"), Err(Refusal::Arity("blmove")));
    assert_eq!(
        read("BRPOPLPUSH a b 0 1"),
        Err(Refusal::Arity("brpoplpush"))
    );
}
