use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_storage::{Call, Calling, Digest, Interpret, Interpreted, interpret_with};

use crate::connection::{Connection, Local, Server};
use crate::frame::Request;
use crate::keyspace::memory::Memory;
use crate::reply::{Protocol, Reply};

/// Scripts of two words at most: `set` runs `SET KEYS[1] ARGV[1]` and
/// replies what it replied, `echo` replies the keys and arguments, and
/// anything else fails.
struct Words;

impl Interpret for Words {
    fn interpret(&self, body: &[u8], call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let reply = match body {
            b"set" => {
                let mut words = vec![b"SET".to_vec()];
                words.extend(call.keys().first().cloned());
                words.extend(call.args().first().cloned());
                Local::new(session).command(crate::read(Request::new(words)).unwrap())
            }
            b"echo" => Reply::Array(
                call.keys()
                    .iter()
                    .chain(call.args())
                    .map(|word| Reply::Bulk(word.clone()))
                    .collect(),
            ),
            _ => {
                let mut out = Vec::new();
                Reply::from(crate::refusal::Refusal::Scripted("ERR boom".to_owned()))
                    .encode(Protocol::Resp3, &mut out);
                return Interpreted::Failed(out);
            }
        };
        let mut out = Vec::new();
        reply.encode(Protocol::Resp3, &mut out);
        Interpreted::Replied(out)
    }
}

fn run(connection: &mut Connection<'_, Memory>, line: &str) -> Reply {
    let _given = interpret_with(Arc::new(Words));
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    match crate::read(Request::new(words)) {
        Ok(command) => connection.run(command).now_or_never().unwrap().0,
        Err(refusal) => Reply::from(refusal),
    }
}

fn bulk(text: &str) -> Reply {
    Reply::Bulk(text.as_bytes().to_vec())
}

#[test]
fn eval_runs_a_script_where_its_keys_are_and_keeps_it() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    assert_eq!(run(&mut connection, "EVAL set 1 k v"), Reply::OK);
    assert_eq!(run(&mut connection, "GET k"), bulk("v"));
    let sha = Digest::of(b"set").hex();
    assert_eq!(
        run(&mut connection, &format!("EVALSHA {sha} 1 k w")),
        Reply::OK
    );
    assert_eq!(run(&mut connection, "GET k"), bulk("w"));
    assert_eq!(
        run(&mut connection, "EVAL echo 2 a b c"),
        Reply::Array(vec![bulk("a"), bulk("b"), bulk("c")])
    );
}

#[test]
fn a_shard_without_the_body_is_sent_the_one_the_server_keeps() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    let sha = Digest::of(b"echo").hex();
    assert_eq!(
        run(&mut connection, &format!("EVALSHA {sha} 0 x")),
        Reply::from(crate::refusal::Refusal::NoScript),
        "neither holds it"
    );
    assert_eq!(run(&mut connection, "SCRIPT LOAD echo"), bulk(&sha));
    assert_eq!(
        run(
            &mut connection,
            &format!("SCRIPT EXISTS {sha} {}", "0".repeat(40))
        ),
        Reply::Array(vec![Reply::Integer(1), Reply::Integer(0)])
    );
    assert_eq!(
        run(&mut connection, &format!("EVALSHA {sha} 0 x")),
        Reply::Array(vec![bulk("x")]),
        "the server sent the body it loaded"
    );
    assert_eq!(run(&mut connection, "SCRIPT FLUSH"), Reply::OK);
    assert_eq!(
        run(&mut connection, &format!("EVALSHA {sha} 0 y")),
        Reply::Array(vec![bulk("y")]),
        "the shard keeps the body it was sent"
    );
    assert_eq!(
        run(&mut connection, "EVALSHA nothex 0"),
        Reply::from(crate::refusal::Refusal::NoScript)
    );
}

#[test]
fn a_failed_script_replies_its_error_and_bad_counts_are_refused() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    assert_eq!(
        run(&mut connection, "EVAL nonsense 1 k"),
        Reply::from(crate::refusal::Refusal::Scripted("ERR boom".to_owned()))
    );
    assert_eq!(
        run(&mut connection, "EVAL echo 3 a b"),
        Reply::from(crate::refusal::Refusal::KeysPastArgs)
    );
    assert!(matches!(
        run(&mut connection, "EVAL echo -1"),
        Reply::Refused(_)
    ));
    assert_eq!(
        run(&mut connection, "SCRIPT KILL"),
        Reply::from(crate::refusal::Refusal::Syntax)
    );
    for how in ["ASYNC", "sync"] {
        assert_eq!(
            run(&mut connection, &format!("SCRIPT FLUSH {how}")),
            Reply::OK,
            "{how}"
        );
    }
    for line in ["SCRIPT FLUSH LATER", "SCRIPT FLUSH SYNC more"] {
        assert!(
            matches!(run(&mut connection, line), Reply::Refused(_)),
            "{line}"
        );
    }
}
