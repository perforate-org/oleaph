use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_client::Error;
use oleaph_storage::{Abort, Deadline, Failure, KvOp, Lifetime, Quota, Session};

use super::Local;
use crate::command::Command;
use crate::frame::Request;
use crate::reply::Reply;

type Living = BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)>;

fn command(words: &[&str]) -> Command {
    let args: Vec<Vec<u8>> = words.iter().map(|word| word.as_bytes().to_vec()).collect();
    crate::read(Request::new(args)).unwrap()
}

fn run_all(held: &mut Living, commands: &[&[&str]]) -> (Vec<Reply>, Vec<KvOp>) {
    let mut session = Session::new(Deadline::ZERO, held);
    let replies = {
        let local = Local::new(&mut session);
        commands
            .iter()
            .map(|words| local.command(command(words)))
            .collect()
    };
    (replies, session.into_batch().ops().to_vec())
}

fn bulk(text: &str) -> Reply {
    Reply::Bulk(text.as_bytes().to_vec())
}

#[test]
fn strings_run_one_after_another_and_see_each_other() {
    let (replies, _writes) = run_all(
        &mut Living::new(),
        &[
            &["SET", "k", "1"],
            &["INCRBY", "k", "4"],
            &["GET", "k"],
            &["SET", "t", "x"],
            &["INCR", "t"],
            &["GET", "t"],
        ],
    );
    assert_eq!(replies[0], Reply::OK);
    assert_eq!(replies[1], Reply::Integer(5));
    assert_eq!(replies[2], bulk("5"));
    assert!(matches!(replies[4], Reply::Refused(_)), "{:?}", replies[4]);
    assert_eq!(replies[5], bulk("x"), "the refused INCR wrote nothing");
}

#[test]
fn values_of_other_kinds_are_written_and_read_where_the_keys_are() {
    let (replies, writes) = run_all(
        &mut Living::new(),
        &[
            &["HSET", "h", "a", "1", "b", "2"],
            &["HGETALL", "h"],
            &["ZADD", "z", "3", "c", "1", "a", "2", "b"],
            &["ZRANGE", "z", "0", "1"],
            &["ZRANK", "z", "c"],
            &["RPUSH", "l", "x", "y", "z"],
            &["LRANGE", "l", "1", "-1"],
            &["SADD", "s", "m"],
            &["SMEMBERS", "s"],
            &["GET", "h"],
        ],
    );
    assert_eq!(replies[0], Reply::Integer(2));
    assert_eq!(
        replies[1],
        Reply::Map(vec![(bulk("a"), bulk("1")), (bulk("b"), bulk("2"))])
    );
    assert_eq!(replies[3], Reply::Array(vec![bulk("a"), bulk("b")]));
    assert_eq!(replies[4], Reply::Integer(2));
    assert_eq!(replies[6], Reply::Array(vec![bulk("y"), bulk("z")]));
    assert_eq!(replies[8], Reply::Array(vec![bulk("m")]));
    assert_eq!(replies[9], Reply::Nil, "GET reads the string alone");
    assert!(!writes.is_empty(), "the writes are the session's");
}

#[test]
fn what_only_a_gateway_runs_is_refused() {
    let (replies, writes) = run_all(
        &mut Living::new(),
        &[
            &["MULTI"],
            &["BLPOP", "l", "0"],
            &["KEYS", "*"],
            &["SUBSCRIBE", "c"],
            &["EVAL", "return 1", "0"],
        ],
    );
    for reply in replies {
        assert_eq!(
            reply,
            Reply::from(crate::refusal::Refusal::NotFromScript),
            "refused"
        );
    }
    assert!(writes.is_empty());
}

/// Commands of every kind, some refused.
const MIXED: &[&[&str]] = &[
    &["SET", "k", "1", "NX"],
    &["SET", "k", "2", "NX", "GET"],
    &["INCRBY", "k", "4"],
    &["APPEND", "k", "0"],
    &["MSET", "a", "1", "b", "2"],
    &["MGET", "a", "b", "c"],
    &["DEL", "a", "c"],
    &["EXISTS", "a", "b"],
    &["HSET", "h", "f", "1"],
    &["HINCRBY", "h", "f", "2"],
    &["HGET", "h", "f"],
    &["HDEL", "h", "g"],
    &["INCR", "h"],
    &["TYPE", "h"],
    &["ZADD", "z", "5", "x", "1", "y"],
    &["ZINCRBY", "z", "10", "y"],
    &["ZRANGE", "z", "0", "-1", "WITHSCORES"],
    &["ZREVRANK", "z", "x"],
    &["ZRANGEBYSCORE", "z", "-inf", "6"],
    &["ZREM", "z", "x"],
    &["ZCARD", "z"],
    &["LPUSH", "l", "a", "b", "a"],
    &["LPOS", "l", "a", "RANK", "-1"],
    &["LINDEX", "l", "-1"],
    &["LPOP", "l"],
    &["LLEN", "l"],
    &["SADD", "s", "p", "q"],
    &["SADD", "t", "q"],
    &["SINTER", "s", "t"],
    &["SISMEMBER", "s", "p"],
    &["SREM", "s", "p"],
    &["HGETALL", "z"],
    &["EXPIRE", "k", "100"],
    &["TTL", "k"],
    &["GETDEL", "b"],
    &["SINTERSTORE", "u", "s", "t"],
    &["SMOVE", "s", "t", "q"],
    &["SMEMBERS", "u"],
];

/// A command runs where the keys are as it runs at a gateway.
#[test]
fn commands_reply_as_at_a_gateway() {
    let (replies, _writes) = run_all(&mut Living::new(), MIXED);
    let memory = crate::keyspace::memory::Memory::default();
    let server = crate::connection::Server::default();
    let mut connection = crate::connection::Connection::new(&memory, &server, 0);
    for (words, reply) in MIXED.iter().zip(replies) {
        let (gateway, _after) = connection.run(command(words)).now_or_never().unwrap();
        assert_eq!(reply, gateway, "{words:?}");
    }
}

/// What the commands of a script never ask still answers as a session
/// holds it, or fails where only a gateway serves it.
#[test]
fn the_keyspace_answers_from_the_session() {
    use crate::keyspace::Keyspace as _;

    let mut held = Living::new();
    let _old = held.insert(b"k".to_vec(), (b"v".to_vec(), Lifetime::Lasting));
    let mut session = Session::new(Deadline::ZERO, &mut held);
    let local = Local::new(&mut session);
    let keys = [b"k".to_vec(), b"x".to_vec()];
    let found = local.get_all(&keys, Quota::MOST).now_or_never().unwrap();
    assert_eq!(found.unwrap(), [Some(b"v".to_vec()), None]);
    let none = local.get_all(&keys, Quota::of(1)).now_or_never().unwrap();
    assert!(
        matches!(
            none,
            Err(Error::Refused(Abort::Failed(Failure::TooMuch(_))))
        ),
        "{none:?}"
    );
    let waits = local
        .blocked(&[b"k".to_vec()], std::time::Duration::ZERO)
        .now_or_never()
        .unwrap();
    assert!(waits.is_err(), "no pop waits in a script");
    let paged = local.page(b"").now_or_never().unwrap();
    assert!(paged.is_err(), "no script reads every key");
    let call = oleaph_storage::Call::new(oleaph_storage::Digest::of(b""), Vec::new(), Vec::new());
    let called = local.call(call).now_or_never().unwrap();
    assert!(called.is_err(), "no script calls another");
    assert!(format!("{local:?}").starts_with("Local"));
}
