use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_storage::{
    Body, Call, Callee, Calling, Digest, Interpret, Interpreted, Language, Library, Registered,
    Writes, interpret_with,
};

use crate::connection::{Connection, Local, Server};
use crate::frame::Request;
use crate::keyspace::memory::Memory;
use crate::reply::{Protocol, Reply};

/// Scripts of two words at most: `set` runs `SET KEYS[1] ARGV[1]` and
/// replies what it replied, `echo` replies the keys and arguments, and
/// anything else fails.
struct Words;

impl Interpret for Words {
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let body = body.bytes();
        let word = match call.callee() {
            Callee::Function(name) => match self.register(body) {
                Ok(library) if library.function(name).is_some() => &**name,
                _ => b"missing",
            },
            Callee::Script | _ => body,
        };
        let reply = match word {
            b"set" => {
                let mut words = vec![b"SET".to_vec()];
                words.extend(call.keys().iter().next().cloned());
                words.extend(call.args().first().cloned());
                Local::with_access(session, call.access())
                    .command(crate::read(Request::new(words)).unwrap())
            }
            b"echo" => Reply::Array(
                call.keys()
                    .iter()
                    .chain(call.args())
                    .map(|said| Reply::Bulk(said.clone()))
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

    /// A library of `NAME=f,g~`: the library `NAME`, of the functions
    /// `f` and `g`, which never writes.
    fn register(&self, code: &[u8]) -> Result<Library, String> {
        let text = std::str::from_utf8(code).map_err(|_| "ERR bad library".to_owned())?;
        let (name, functions) = text.split_once('=').ok_or("ERR bad library")?;
        let functions = functions
            .split(',')
            .map(|function| {
                let (named, writes) = function
                    .strip_suffix('~')
                    .map_or((function, Writes::May), |never| (never, Writes::Never));
                Registered::new(named.as_bytes().to_vec(), writes)
            })
            .collect();
        Ok(Library::new(
            name.as_bytes().to_vec(),
            code.to_vec(),
            functions,
        ))
    }
}

pub(super) fn run(connection: &mut Connection<'_, Memory>, line: &str) -> Reply {
    let _given = interpret_with(Language::Lua, Arc::new(Words));
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    match crate::read(Request::new(words)) {
        Ok(command) => connection.run(command).now_or_never().unwrap().0,
        Err(refusal) => Reply::from(refusal),
    }
}

pub(super) fn bulk(text: &str) -> Reply {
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

#[test]
fn a_read_only_script_writes_nothing() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    let refused = Reply::from(crate::refusal::Refusal::Scripted(
        crate::refusal::Refusal::ReadOnlyScript.to_string(),
    ));
    assert_eq!(run(&mut connection, "EVAL_RO set 1 k v"), refused);
    let sha = Digest::of(b"set").hex();
    assert_eq!(
        run(&mut connection, &format!("EVALSHA_RO {sha} 1 k v")),
        refused
    );
    assert_eq!(run(&mut connection, "GET k"), Reply::Nil);
    assert_eq!(
        run(&mut connection, "EVAL_RO echo 1 a"),
        Reply::Array(vec![bulk("a")])
    );
    assert_eq!(run(&mut connection, "FUNCTION LOAD lib=set~"), bulk("lib"));
    assert_eq!(
        run(&mut connection, "FCALL set 1 k v"),
        refused,
        "a function that says it never writes must not"
    );
    assert_eq!(run(&mut connection, "GET k"), Reply::Nil);
}
