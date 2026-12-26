//! Sorted sets: members counted under a head, read by rank and by score.

use std::fmt::Write as _;

use super::{check, check_timed};

/// The bulk strings `words` spell, as an array.
fn array(words: &[&str]) -> String {
    words
        .iter()
        .fold(format!("*{}\r\n", words.len()), |mut out, word| {
            let _written = write!(out, "${}\r\n{word}\r\n", word.len());
            out
        })
}

#[test]
fn members_are_added_scored_and_removed() {
    let board = array(&["c", "b", "a"]);
    check(&[
        ("ZADD z 2 a 3 b 1 c", ":3\r\n"),
        ("ZADD z 5 a 3 b 4 d", ":1\r\n"),
        ("ZADD z CH 6 a 3 b", ":1\r\n"),
        ("ZCARD z", ":4\r\n"),
        ("ZCARD none", ":0\r\n"),
        ("ZSCORE z a", "$1\r\n6\r\n"),
        ("ZSCORE z none", "$-1\r\n"),
        ("ZSCORE none a", "$-1\r\n"),
        ("ZMSCORE z c x b", "*3\r\n$1\r\n1\r\n$-1\r\n$1\r\n3\r\n"),
        ("ZINCRBY z 1.5 c", "$3\r\n2.5\r\n"),
        ("ZINCRBY z 2 new", "$1\r\n2\r\n"),
        ("ZREM z new d x", ":2\r\n"),
        ("ZRANGE z 0 -1", &board),
        ("TYPE z", "+zset\r\n"),
        ("EXISTS z", ":1\r\n"),
        ("ZREM z a b c", ":3\r\n"),
        ("EXISTS z", ":0\r\n"),
        ("TYPE z", "+none\r\n"),
    ]);
}

#[test]
fn zadd_takes_its_conditions() {
    check(&[
        ("ZADD z 5 a", ":1\r\n"),
        ("ZADD z NX 9 a 1 b", ":1\r\n"),
        ("ZADD z XX 9 a 1 c", ":0\r\n"),
        ("ZSCORE z a", "$1\r\n9\r\n"),
        ("ZADD z GT CH 3 a", ":0\r\n"),
        ("ZADD z LT CH 3 a", ":1\r\n"),
        ("ZADD z GT 7 new", ":1\r\n"),
        ("ZADD z INCR 2 a", "$1\r\n5\r\n"),
        ("ZADD z INCR NX 2 a", "$-1\r\n"),
        ("ZADD z INCR LT 2 a", "$-1\r\n"),
        ("ZADD z INCR LT -2 a", "$1\r\n3\r\n"),
        ("ZADD z 1 a 2", "-ERR syntax error\r\n"),
        ("ZADD z x a", "-ERR value is not a valid float\r\n"),
        ("ZADD z nan a", "-ERR value is not a valid float\r\n"),
        (
            "ZADD z NX XX 1 a",
            "-ERR XX and NX options at the same time are not compatible\r\n",
        ),
        (
            "ZADD z NX GT 1 a",
            "-ERR GT, LT, and/or NX options at the same time are not compatible\r\n",
        ),
        (
            "ZADD z INCR 1 a 2 b",
            "-ERR INCR option supports a single increment-element pair\r\n",
        ),
        ("ZADD z inf top -inf bottom", ":2\r\n"),
        ("ZSCORE z top", "$3\r\ninf\r\n"),
        (
            "ZINCRBY z -inf top",
            "-ERR resulting score is not a number (NaN)\r\n",
        ),
    ]);
}

#[test]
fn ranges_read_by_rank() {
    check(&[
        ("ZADD z 1 a 2 b 3 c 4 d", ":4\r\n"),
        ("ZRANGE z 0 1", &array(&["a", "b"])),
        ("ZRANGE z -2 -1", &array(&["c", "d"])),
        ("ZRANGE z 1 100", &array(&["b", "c", "d"])),
        ("ZRANGE z 3 1", "*0\r\n"),
        ("ZRANGE z -100 0", &array(&["a"])),
        ("ZRANGE z 0 0 REV", &array(&["d"])),
        ("ZREVRANGE z 0 1 WITHSCORES", &array(&["d", "4", "c", "3"])),
        ("ZRANGE z 0 -1 LIMIT 0 1", "-ERR syntax error\r\n"),
        ("ZRANGE none 0 -1", "*0\r\n"),
        ("ZRANK z c", ":2\r\n"),
        ("ZREVRANK z c", ":1\r\n"),
        ("ZRANK z c WITHSCORE", "*2\r\n:2\r\n$1\r\n3\r\n"),
        ("ZRANK z x", "$-1\r\n"),
        ("ZRANK z x WITHSCORE", "*-1\r\n"),
        ("ZRANK none a", "$-1\r\n"),
    ]);
}

#[test]
fn ranges_read_by_score() {
    check(&[
        ("ZADD z 1 a 2 b 2 bb 3 c 4 d", ":5\r\n"),
        ("ZRANGEBYSCORE z 2 3", &array(&["b", "bb", "c"])),
        ("ZRANGEBYSCORE z (2 +inf", &array(&["c", "d"])),
        ("ZRANGEBYSCORE z -inf (2 WITHSCORES", &array(&["a", "1"])),
        ("ZRANGEBYSCORE z 1 4 LIMIT 1 2", &array(&["b", "bb"])),
        ("ZRANGEBYSCORE z 1 4 LIMIT 3 -1", &array(&["c", "d"])),
        ("ZRANGEBYSCORE z 1 4 LIMIT -1 2", "*0\r\n"),
        ("ZREVRANGEBYSCORE z 3 2", &array(&["c", "bb", "b"])),
        ("ZRANGE z 3 (2 BYSCORE REV", &array(&["c"])),
        ("ZRANGE z 0 10 BYSCORE LIMIT 0 2", &array(&["a", "b"])),
        ("ZRANGEBYSCORE z 3 2", "*0\r\n"),
        ("ZRANGEBYSCORE z x 2", "-ERR min or max is not a float\r\n"),
        ("ZCOUNT z 2 3", ":3\r\n"),
        ("ZCOUNT z (1 (4", ":3\r\n"),
        ("ZCOUNT z -inf +inf", ":5\r\n"),
        ("ZCOUNT none -inf +inf", ":0\r\n"),
    ]);
}

#[test]
fn a_key_holds_one_kind() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SET s v", "+OK\r\n"),
        ("ZADD s 1 a", wrong),
        ("ZSCORE s a", wrong),
        ("ZCARD s", wrong),
        ("ZRANGE s 0 -1", wrong),
        ("ZRANK s a", wrong),
        ("HSET h a 1", ":1\r\n"),
        ("ZADD h 1 a", wrong),
        ("ZCOUNT h -inf +inf", wrong),
        ("ZADD z 1 a", ":1\r\n"),
        ("HSET z a 1", wrong),
        ("HGET z a", wrong),
        ("HGETALL z", wrong),
        ("INCR z", wrong),
        ("SETNX z v", wrong),
        ("GET z", "$-1\r\n"),
        ("SET z v", "+OK\r\n"),
        ("TYPE z", "+string\r\n"),
        ("ZCARD z", wrong),
        ("DEL z", ":1\r\n"),
        // What the set left behind is gone with it.
        ("ZADD z 2 b", ":1\r\n"),
        ("ZRANGE z 0 -1 WITHSCORES", &array(&["b", "2"])),
        ("ZCOUNT z -inf +inf", ":1\r\n"),
        ("DEL z s h none", ":3\r\n"),
        ("ZRANGE z 0 -1", "*0\r\n"),
    ]);
}

#[test]
fn a_sorted_set_expires_whole() {
    check_timed(&[
        ("ZADD z 1 a 2 b", ":2\r\n"),
        ("EXPIRE z 10", ":1\r\n"),
        ("ZADD z 3 c", ":1\r\n"),
        ("PTTL z", ":10000\r\n"),
        ("WAIT 9999", ""),
        ("ZCARD z", ":3\r\n"),
        ("ZRANGE z 0 -1", &array(&["a", "b", "c"])),
        ("WAIT 1", ""),
        ("ZCARD z", ":0\r\n"),
        ("ZRANGE z 0 -1", "*0\r\n"),
        ("ZSCORE z a", "$-1\r\n"),
        ("ZADD z 5 d", ":1\r\n"),
        ("ZRANGE z 0 -1", &array(&["d"])),
    ]);
}
