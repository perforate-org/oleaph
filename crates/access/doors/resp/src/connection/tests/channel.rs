//! Channels: messages reach those who listen when they are published,
//! by name or by pattern, and no one else.

use std::sync::Arc;

use futures_util::FutureExt as _;
use parking_lot::Mutex;

use super::{After, Connection, MOST_HEARD, Relay, Server, check, one};
use crate::keyspace::memory::Memory;
use crate::reply::Reply;

/// Shows `reply` as RESP, in the version `connection` speaks.
fn shown(connection: &Connection<'_, Memory>, reply: &Reply) -> String {
    let mut out = Vec::new();
    reply.encode(connection.protocol(), &mut out);
    String::from_utf8(out).unwrap()
}

/// Runs `line` on `connection`: its reply, as RESP.
pub(super) fn said(connection: &mut Connection<'_, Memory>, line: &str) -> String {
    let reply = one(connection, line);
    shown(connection, &reply)
}

/// Runs each of `lines` on `connection`, whatever their replies.
fn ran(connection: &mut Connection<'_, Memory>, lines: &[&str]) {
    for line in lines {
        let _reply = one(connection, line);
    }
}

/// What `connection` heard, if anything, as RESP, and whether it goes
/// on.
pub(super) fn heard(connection: &mut Connection<'_, Memory>) -> Option<(String, After)> {
    let mut out = Vec::new();
    let after = connection.heard(&mut out).now_or_never()?;
    Some((String::from_utf8(out).unwrap(), after))
}

#[test]
fn a_message_reaches_those_who_listen() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut listener = Connection::new(&memory, &server, 1);
    let mut matcher = Connection::new(&memory, &server, 2);
    let mut publisher = Connection::new(&memory, &server, 3);
    assert_eq!(heard(&mut listener), None, "nothing to hear yet");
    assert_eq!(
        said(&mut listener, "SUBSCRIBE news chat news"),
        "*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n\
         *3\r\n$9\r\nsubscribe\r\n$4\r\nchat\r\n:2\r\n\
         *3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:2\r\n",
        "subscribed"
    );
    assert_eq!(
        said(&mut matcher, "PSUBSCRIBE n*"),
        "*3\r\n$10\r\npsubscribe\r\n$2\r\nn*\r\n:1\r\n",
        "psubscribed"
    );
    assert_eq!(said(&mut publisher, "PUBLISH news hi"), ":2\r\n", "both");
    assert_eq!(said(&mut publisher, "PUBLISH chat yo"), ":1\r\n", "one");
    assert_eq!(said(&mut publisher, "PUBLISH other x"), ":0\r\n", "none");
    assert_eq!(
        heard(&mut listener),
        Some((
            "*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$2\r\nhi\r\n\
             *3\r\n$7\r\nmessage\r\n$4\r\nchat\r\n$2\r\nyo\r\n"
                .to_owned(),
            After::Open
        )),
        "in order, together"
    );
    assert_eq!(
        heard(&mut matcher),
        Some((
            "*4\r\n$8\r\npmessage\r\n$2\r\nn*\r\n$4\r\nnews\r\n$2\r\nhi\r\n".to_owned(),
            After::Open
        )),
        "matched"
    );
    assert_eq!(heard(&mut listener), None, "nothing more");
}

#[test]
fn resp3_hears_pushes_and_runs_any_command() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut listener = Connection::new(&memory, &server, 1);
    let mut publisher = Connection::new(&memory, &server, 2);
    ran(&mut listener, &["HELLO 3"]);
    assert_eq!(
        said(&mut listener, "SUBSCRIBE c"),
        ">3\r\n$9\r\nsubscribe\r\n$1\r\nc\r\n:1\r\n",
        "a push"
    );
    assert_eq!(said(&mut listener, "SET k v"), "+OK\r\n", "any command");
    assert_eq!(said(&mut listener, "PING"), "+PONG\r\n", "a plain pong");
    ran(&mut publisher, &["PUBLISH c m"]);
    assert_eq!(
        heard(&mut listener),
        Some((
            ">3\r\n$7\r\nmessage\r\n$1\r\nc\r\n$1\r\nm\r\n".to_owned(),
            After::Open
        )),
        "a push"
    );
}

#[test]
fn resp2_listeners_run_only_commands_about_listening() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut listener = Connection::new(&memory, &server, 1);
    ran(&mut listener, &["SUBSCRIBE c"]);
    assert!(
        said(&mut listener, "GET k").starts_with("-ERR Can't execute"),
        "refused"
    );
    assert_eq!(
        said(&mut listener, "PING"),
        "*2\r\n$4\r\npong\r\n$0\r\n\r\n",
        "pong as an array"
    );
    assert_eq!(
        said(&mut listener, "PING x"),
        "*2\r\n$4\r\npong\r\n$1\r\nx\r\n",
        "with its message"
    );
    assert_eq!(
        said(&mut listener, "PSUBSCRIBE p*"),
        "*3\r\n$10\r\npsubscribe\r\n$2\r\np*\r\n:2\r\n",
        "more listening"
    );
    assert_eq!(
        said(&mut listener, "UNSUBSCRIBE"),
        "*3\r\n$11\r\nunsubscribe\r\n$1\r\nc\r\n:1\r\n",
        "every channel"
    );
    assert_eq!(
        said(&mut listener, "PUNSUBSCRIBE p* q*"),
        "*3\r\n$12\r\npunsubscribe\r\n$2\r\np*\r\n:0\r\n\
         *3\r\n$12\r\npunsubscribe\r\n$2\r\nq*\r\n:0\r\n",
        "each named"
    );
    assert_eq!(said(&mut listener, "GET k"), "$-1\r\n", "listening no more");
    assert_eq!(
        said(&mut listener, "UNSUBSCRIBE"),
        "*3\r\n$11\r\nunsubscribe\r\n$-1\r\n:0\r\n",
        "none to stop"
    );
}

#[test]
fn reset_and_closing_stop_listening() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut publisher = Connection::new(&memory, &server, 3);
    let mut reset = Connection::new(&memory, &server, 1);
    ran(&mut reset, &["SUBSCRIBE c"]);
    {
        let mut closed = Connection::new(&memory, &server, 2);
        ran(&mut closed, &["PSUBSCRIBE *"]);
        assert_eq!(said(&mut publisher, "PUBLISH c m"), ":2\r\n", "both");
    }
    assert_eq!(said(&mut publisher, "PUBSUB NUMPAT"), ":0\r\n", "forgotten");
    assert_eq!(said(&mut publisher, "PUBLISH c m"), ":1\r\n", "closed");
    assert_eq!(said(&mut reset, "RESET"), "+RESET\r\n", "reset");
    assert_eq!(said(&mut publisher, "PUBLISH c m"), ":0\r\n", "reset");
    assert_eq!(said(&mut reset, "GET k"), "$-1\r\n", "listening no more");
    assert_eq!(heard(&mut reset), None, "nothing to hear");
}

#[test]
fn pubsub_tells_who_listens() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut first = Connection::new(&memory, &server, 1);
    let mut second = Connection::new(&memory, &server, 2);
    ran(&mut first, &["SUBSCRIBE a b"]);
    ran(&mut second, &["SUBSCRIBE a"]);
    ran(&mut second, &["PSUBSCRIBE x* y*"]);
    ran(&mut first, &["PSUBSCRIBE x*"]);
    let mut asker = Connection::new(&memory, &server, 3);
    assert_eq!(
        said(&mut asker, "PUBSUB CHANNELS"),
        "*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        "all"
    );
    assert_eq!(
        said(&mut asker, "PUBSUB CHANNELS b*"),
        "*1\r\n$1\r\nb\r\n",
        "matched"
    );
    assert_eq!(
        said(&mut asker, "PUBSUB NUMSUB a c"),
        "*4\r\n$1\r\na\r\n:2\r\n$1\r\nc\r\n:0\r\n",
        "counted"
    );
    assert_eq!(said(&mut asker, "PUBSUB NUMPAT"), ":2\r\n", "patterns");
}

#[test]
fn channel_commands_read_their_words() {
    check(&[
        (
            "SUBSCRIBE",
            "-ERR wrong number of arguments for 'subscribe' command\r\n",
        ),
        (
            "PUBLISH c",
            "-ERR wrong number of arguments for 'publish' command\r\n",
        ),
        (
            "PUBSUB NUMPAT x",
            "-ERR wrong number of arguments for 'pubsub' command\r\n",
        ),
        ("PUBSUB OTHER", "-ERR syntax error\r\n"),
        ("PUBSUB NUMSUB", "*0\r\n"),
    ]);
}

#[test]
fn what_was_heard_is_sent_at_most_so_much_at_once() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut listener = Connection::new(&memory, &server, 1);
    let mut publisher = Connection::new(&memory, &server, 2);
    ran(&mut listener, &["SUBSCRIBE c"]);
    // A push of a message on `c` takes 34 bytes besides the message's
    // own, when its length has five digits.
    let filling = "m".repeat(MOST_HEARD.saturating_sub(34));
    ran(
        &mut publisher,
        &[&format!("PUBLISH c {filling}"), "PUBLISH c next"],
    );
    let (first, _) = heard(&mut listener).unwrap();
    assert_eq!(first.len(), MOST_HEARD, "the first alone");
    let (second, _) = heard(&mut listener).unwrap();
    assert!(second.ends_with("$4\r\nnext\r\n"), "then the next");
}

/// A relay that keeps what it is handed.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<(Vec<u8>, Vec<u8>)>>);

impl Relay for Kept {
    fn relay(&self, channel: &[u8], message: &[u8]) {
        self.0.lock().push((channel.to_vec(), message.to_vec()));
    }
}

#[test]
fn what_is_published_goes_on_and_what_is_heard_comes_in() {
    let memory = Memory::default();
    let kept = Arc::new(Kept::default());
    let relay: Arc<dyn Relay> = Arc::<Kept>::clone(&kept);
    let server = Server::relaying(relay);
    let mut listener = Connection::new(&memory, &server, 1);
    let mut publisher = Connection::new(&memory, &server, 2);
    ran(&mut listener, &["SUBSCRIBE c"]);
    assert_eq!(said(&mut publisher, "PUBLISH c here"), ":1\r\n", "here");
    assert_eq!(
        said(&mut publisher, "PUBLISH d none"),
        ":0\r\n",
        "none here"
    );
    assert_eq!(
        *kept.0.lock(),
        vec![
            (b"c".to_vec(), b"here".to_vec()),
            (b"d".to_vec(), b"none".to_vec())
        ],
        "handed on, listened on or not"
    );
    server.hear(b"c", b"there");
    let (heard, _) = heard(&mut listener).unwrap();
    assert!(heard.ends_with("$5\r\nthere\r\n"), "{heard:?}");
    assert_eq!(kept.0.lock().len(), 2, "what is heard goes no further");
}
