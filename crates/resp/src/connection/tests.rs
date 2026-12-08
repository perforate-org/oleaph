use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_client::{Error, Next, Page};
use oleaph_storage::{KvOp, WriteBatch};
use parking_lot::Mutex;
use proptest::prelude::*;

use super::{After, Connection, Cursors, stored_integer};
use crate::frame::{Request, words};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

/// Keys in memory, paged two at a time.
#[derive(Default)]
struct Memory {
    keys: Mutex<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Keyspace for Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.keys.lock().get(key).cloned())
    }

    async fn get_all(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let held = self.keys.lock();
        let values = keys.iter().map(|key| held.get(key).cloned()).collect();
        drop(held);
        Ok(values)
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        let mut held = self.keys.lock();
        for op in batch.ops() {
            match op {
                KvOp::Put { key, value } => {
                    let _old = held.insert(key.clone(), value.clone());
                }
                KvOp::Delete { key } => {
                    let _old = held.remove(key);
                }
                _ => panic!("no other op"),
            }
        }
        drop(held);
        Ok(())
    }

    async fn change<T: Send>(
        &self,
        key: &[u8],
        mut change: impl FnMut(Option<&[u8]>) -> (Next, T) + Send,
    ) -> Result<T, Error> {
        let mut held = self.keys.lock();
        let (next, answer) = change(held.get(key).map(Vec::as_slice));
        match next {
            Next::Keep => {}
            Next::Put(value) => {
                let _old = held.insert(key.to_vec(), value);
            }
            Next::Delete => {
                let _old = held.remove(key);
            }
            _ => panic!("no other change"),
        }
        drop(held);
        Ok(answer)
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = self
            .keys
            .lock()
            .range(start.to_vec()..)
            .take(3)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let next = if entries.len() == 3 {
            entries.pop().map(|(key, _)| key)
        } else {
            None
        };
        Ok(Page::new(entries, next))
    }
}

/// Runs each line on one connection, and shows each reply as RESP.
fn session(memory: &Memory, lines: &[&str]) -> Vec<String> {
    let cursors = Cursors::default();
    let mut connection = Connection::new(memory, &cursors, 7);
    lines
        .iter()
        .map(|line| {
            let request = Request::new(words(line.as_bytes()).unwrap());
            let reply = match crate::read(request) {
                Ok(command) => connection.run(command).now_or_never().unwrap().0,
                Err(refusal) => Reply::from(refusal),
            };
            let mut out = Vec::new();
            reply.encode(connection.protocol(), &mut out);
            String::from_utf8(out).unwrap()
        })
        .collect()
}

fn check(lines: &[(&str, &str)]) {
    let memory = Memory::default();
    let asked: Vec<&str> = lines.iter().map(|(line, _)| *line).collect();
    let answered = session(&memory, &asked);
    for ((line, expected), answer) in lines.iter().zip(answered) {
        assert_eq!(answer, *expected, "{line}");
    }
}

#[test]
fn strings_are_set_and_read() {
    check(&[
        ("GET k", "$-1\r\n"),
        ("SET k v", "+OK\r\n"),
        ("GET k", "$1\r\nv\r\n"),
        ("SET k w NX", "$-1\r\n"),
        ("SET k w XX GET", "$1\r\nv\r\n"),
        ("SET n 1 XX", "$-1\r\n"),
        ("SET n 1 NX", "+OK\r\n"),
        ("SETNX n 2", ":0\r\n"),
        ("SETNX m 2", ":1\r\n"),
        ("GETSET m 3", "$1\r\n2\r\n"),
        ("STRLEN k", ":1\r\n"),
        ("STRLEN none", ":0\r\n"),
        ("APPEND k xy", ":3\r\n"),
        ("GET k", "$3\r\nwxy\r\n"),
        ("TYPE k", "+string\r\n"),
        ("TYPE none", "+none\r\n"),
        ("GETDEL k", "$3\r\nwxy\r\n"),
        ("GETDEL k", "$-1\r\n"),
    ]);
}

#[test]
fn many_keys_at_once() {
    check(&[
        ("MSET a 1 b 2", "+OK\r\n"),
        ("MGET a x b", "*3\r\n$1\r\n1\r\n$-1\r\n$1\r\n2\r\n"),
        ("EXISTS a a x b", ":3\r\n"),
        ("DEL a a x", ":1\r\n"),
        ("UNLINK b", ":1\r\n"),
        ("EXISTS a b", ":0\r\n"),
    ]);
}

#[test]
fn numbers_add_up() {
    check(&[
        ("INCR c", ":1\r\n"),
        ("INCRBY c 10", ":11\r\n"),
        ("DECR c", ":10\r\n"),
        ("DECRBY c 20", ":-10\r\n"),
        ("SET c 9223372036854775807", "+OK\r\n"),
        ("INCR c", "-ERR increment or decrement would overflow\r\n"),
        ("GET c", "$19\r\n9223372036854775807\r\n"),
        ("SET s x", "+OK\r\n"),
        ("INCR s", "-ERR value is not an integer or out of range\r\n"),
    ]);
}

#[test]
fn stored_integers_are_strict() {
    for (text, number) in [("0", Some(0)), ("-7", Some(-7)), ("12", Some(12))] {
        assert_eq!(stored_integer(text.as_bytes()), number, "{text}");
    }
    for text in ["", "-", "-0", "01", " 1", "1 ", "+1", "1.5"] {
        assert_eq!(stored_integer(text.as_bytes()), None, "{text}");
    }
}

#[test]
fn scans_go_on_from_their_cursor() {
    let memory = Memory::default();
    let replies = session(
        &memory,
        &[
            "MSET a 1 b 2 c 3 d 4",
            "SCAN 0",
            "SCAN 1",
            "SCAN 0 MATCH [bd]",
            "SCAN 0 TYPE hash",
            "SCAN 99",
            "KEYS *",
            "KEYS ?",
        ],
    );
    assert_eq!(
        replies[1], "*2\r\n$1\r\n1\r\n*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        "first page"
    );
    assert_eq!(
        replies[2], "*2\r\n$1\r\n0\r\n*2\r\n$1\r\nc\r\n$1\r\nd\r\n",
        "last page"
    );
    assert_eq!(replies[3], "*2\r\n$1\r\n2\r\n*1\r\n$1\r\nb\r\n", "matched");
    assert_eq!(replies[4], "*2\r\n$1\r\n3\r\n*0\r\n", "no hashes");
    assert_eq!(replies[5], "-ERR invalid cursor\r\n", "unknown cursor");
    let all = "*4\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\nd\r\n";
    assert_eq!(replies[6], all, "every key");
    assert_eq!(replies[7], all, "every key of one byte");
}

#[test]
fn hello_changes_the_version() {
    let memory = Memory::default();
    let replies = session(
        &memory,
        &[
            "GET k",
            "HELLO 3 SETNAME me",
            "GET k",
            "CLIENT GETNAME",
            "RESET",
            "GET k",
            "CLIENT GETNAME",
        ],
    );
    assert_eq!(replies[0], "$-1\r\n", "RESP2 nil");
    assert!(
        replies[1].starts_with("%7\r\n$6\r\nserver\r\n$6\r\noleaph\r\n"),
        "{}",
        replies[1]
    );
    assert!(
        replies[1].contains("$5\r\nproto\r\n:3\r\n"),
        "{}",
        replies[1]
    );
    assert_eq!(replies[2], "_\r\n", "RESP3 null");
    assert_eq!(replies[3], "$2\r\nme\r\n", "named");
    assert_eq!(replies[4], "+RESET\r\n", "reset");
    assert_eq!(replies[5], "$-1\r\n", "RESP2 again");
    assert_eq!(replies[6], "$-1\r\n", "unnamed");
}

#[test]
fn the_connection_and_server_commands_answer() {
    check(&[
        ("PING", "+PONG\r\n"),
        ("PING hi", "$2\r\nhi\r\n"),
        ("ECHO hi", "$2\r\nhi\r\n"),
        ("SELECT 0", "+OK\r\n"),
        ("SELECT 1", "-ERR DB index is out of range\r\n"),
        ("CLIENT ID", ":7\r\n"),
        ("CLIENT SETINFO LIB-NAME x", "+OK\r\n"),
        ("CLIENT SETNAME n", "+OK\r\n"),
        ("CLIENT GETNAME", "$1\r\nn\r\n"),
        ("COMMAND", "*0\r\n"),
        ("COMMAND COUNT", ":0\r\n"),
        ("COMMAND DOCS", "*0\r\n"),
        ("CONFIG GET save", "*0\r\n"),
        (
            "AUTH secret",
            "-ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?\r\n",
        ),
        (
            "FROB",
            "-ERR unknown command 'FROB', with args beginning with: \r\n",
        ),
        (
            "GET",
            "-ERR wrong number of arguments for 'get' command\r\n",
        ),
    ]);
    let memory = Memory::default();
    let info = session(&memory, &["INFO"]);
    assert!(info[0].contains("redis_version:"), "{}", info[0]);
}

#[test]
fn quit_closes_once_answered() {
    let memory = Memory::default();
    let cursors = Cursors::default();
    let mut connection = Connection::new(&memory, &cursors, 1);
    let command = crate::read(Request::new(vec![b"QUIT".to_vec()])).unwrap();
    let (reply, after) = connection.run(command).now_or_never().unwrap();
    assert_eq!((reply, after), (Reply::OK, After::Close), "closes");
    assert_eq!(connection.protocol(), Protocol::Resp2, "still RESP2");
}

#[test]
fn cursors_are_forgotten_oldest_first() {
    let cursors = Cursors::default();
    let first = cursors.keep(b"a".to_vec());
    for _ in 0..super::MOST_CURSORS {
        let _cursor = cursors.keep(b"b".to_vec());
    }
    assert_eq!(cursors.start(first), None, "forgotten");
    assert_eq!(cursors.start(first + 1), Some(b"b".to_vec()), "kept");
    assert_eq!(cursors.start(0), Some(Vec::new()), "zero starts");
}

/// A model of the strings: what each command does to a map.
fn model(held: &mut BTreeMap<Vec<u8>, Vec<u8>>, op: &Op) -> Reply {
    match op {
        Op::Set(key, value) => {
            let _old = held.insert(key.clone(), value.clone());
            Reply::OK
        }
        Op::Get(key) => Reply::value(held.get(key).cloned()),
        Op::Del(key) => Reply::count(usize::from(held.remove(key).is_some())),
        Op::Incr(key) => {
            let old = held.get(key).map_or(Some(0), |old| stored_integer(old));
            match old.map(|old| old.checked_add(1)) {
                Some(Some(new)) => {
                    let _old = held.insert(key.clone(), new.to_string().into_bytes());
                    Reply::Integer(new)
                }
                Some(None) => Refusal::Overflow.into(),
                None => Refusal::NotInteger.into(),
            }
        }
        Op::Append(key, value) => {
            let joined = [held.get(key).cloned().unwrap_or_default(), value.clone()].concat();
            let length = joined.len();
            let _old = held.insert(key.clone(), joined);
            Reply::count(length)
        }
    }
}

#[derive(Debug, Clone)]
enum Op {
    Set(Vec<u8>, Vec<u8>),
    Get(Vec<u8>),
    Del(Vec<u8>),
    Incr(Vec<u8>),
    Append(Vec<u8>, Vec<u8>),
}

impl Op {
    fn request(&self) -> Request {
        let words: Vec<&[u8]> = match self {
            Self::Set(key, value) => vec![b"SET", key, value],
            Self::Get(key) => vec![b"GET", key],
            Self::Del(key) => vec![b"DEL", key],
            Self::Incr(key) => vec![b"INCR", key],
            Self::Append(key, value) => vec![b"APPEND", key, value],
        };
        Request::new(words.into_iter().map(<[u8]>::to_vec).collect())
    }
}

fn op() -> impl Strategy<Value = Op> {
    let key = prop_oneof![Just(b"a".to_vec()), Just(b"b".to_vec())];
    let value = prop_oneof![
        Just(b"1".to_vec()),
        Just(b"-2".to_vec()),
        Just(b"x".to_vec()),
        Just(b"9223372036854775807".to_vec()),
    ];
    prop_oneof![
        (key.clone(), value.clone()).prop_map(|(key, value)| Op::Set(key, value)),
        key.clone().prop_map(Op::Get),
        key.clone().prop_map(Op::Del),
        key.clone().prop_map(Op::Incr),
        (key, value).prop_map(|(key, value)| Op::Append(key, value)),
    ]
}

proptest! {
    #[test]
    fn commands_do_what_the_model_does(ops in proptest::collection::vec(op(), 0..24)) {
        let memory = Memory::default();
        let cursors = Cursors::default();
        let mut connection = Connection::new(&memory, &cursors, 1);
        let mut held = BTreeMap::new();
        for op in &ops {
            let command = crate::read(op.request()).unwrap();
            let (reply, _) = connection.run(command).now_or_never().unwrap();
            prop_assert_eq!(reply, model(&mut held, op), "{:?}", op);
        }
        prop_assert_eq!(&*memory.keys.lock(), &held);
    }
}
