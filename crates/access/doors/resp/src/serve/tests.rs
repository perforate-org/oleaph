//! The server's handling of what arrives on a connection: requests run
//! in order, empty ones skipped, and the connection closed on `QUIT` or
//! on bytes that are no request.

mod crowded;
mod guarded;

use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_doors::{Door, Load, Patience, Store};
use oleaph_statements::{Ended, Times};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Guard, Origin, answer, count, run, serve};
use crate::connection::{After, Connection, Databases, Guests, Server};
use crate::frame::Reader;
use crate::keyspace::memory::Memory;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// What each of `pieces` gets as it arrives on a new connection: the
/// replies, and whether the connection goes on after the last.
fn ran(pieces: &[&[u8]]) -> (Vec<String>, After) {
    let (memory, server) = (Memory::default(), Server::default());
    let mut connection = Connection::new(&memory, &server, 1);
    let mut arrived = Reader::default();
    let mut last = After::Open;
    let replies = pieces.iter().map(|piece| {
        let mut replies = Vec::new();
        arrived.push(piece);
        last = run(
            &mut connection,
            &mut arrived,
            &mut replies,
            &mut Patience::default(),
        )
        .now_or_never()
        .expect("ready")
        .expect("sent");
        String::from_utf8(replies).expect("text")
    });
    (replies.collect(), last)
}

#[test]
fn only_the_rest_of_the_same_request_is_waited_for_no_longer() {
    let (memory, server) = (Memory::default(), Server::default());
    let short = Patience::default().after(Duration::from_secs(50), 0);
    for (piece, left) in [
        ("*1\r\n$4\r\nPI", short),
        ("PING\r\n*1\r\n$4\r\nPI", Patience::default()),
        ("\r\n", Patience::default()),
    ] {
        let mut connection = Connection::new(&memory, &server, 1);
        let (mut arrived, mut patience) = (Reader::default(), short);
        arrived.push(piece.as_bytes());
        let mut told = Vec::new();
        let ran = run(&mut connection, &mut arrived, &mut told, &mut patience);
        assert_eq!(ran.now_or_never().unwrap().unwrap(), After::Open);
        assert_eq!(patience, left, "{piece}");
    }
}

#[test]
fn requests_run_in_order_and_empty_lines_are_skipped() {
    let arrived = b"SET k v\r\n\r\n*2\r\n$3\r\nGET\r\n$1\r\nk\r\nPING\r\n";
    let (replies, after) = ran(&[arrived]);
    assert_eq!(replies, ["+OK\r\n$1\r\nv\r\n+PONG\r\n"], "replies");
    assert_eq!(after, After::Open, "open");
}

#[test]
fn a_partial_request_waits_for_the_rest() {
    let (replies, after) = ran(&[b"PING\r\n*2\r\n$4\r\nPI", b"NG\r\n$1\r\na", b"\r\n"]);
    let expected = ["+PONG\r\n", "", "$1\r\na\r\n"];
    assert_eq!(replies, expected, "each once it is whole");
    assert_eq!(after, After::Open, "open");
}

#[test]
fn quit_closes_before_what_follows() {
    let (replies, after) = ran(&[b"QUIT\r\nPING\r\n"]);
    assert_eq!(replies, ["+OK\r\n"], "nothing after QUIT");
    assert_eq!(after, After::Close, "closed");
}

#[test]
fn a_malformed_request_is_refused_and_closes() {
    let (replies, after) = ran(&[b"PING\r\n*x\r\n"]);
    let refused = "+PONG\r\n-ERR Protocol error: invalid multibulk length\r\n";
    assert_eq!(replies, [refused]);
    assert_eq!(after, After::Close, "closed");
}

/// `ended`, each after `each`.
fn times(each: Duration, ended: &[Ended]) -> Times {
    let mut times = Times::none(each);
    for one in ended {
        times.add(one.clone());
    }
    times
}

//= docs/queries.md#see-what-costs-time
//# Those of a pipeline share its time evenly
#[test]
fn commands_are_counted_by_name_with_an_even_share_of_the_time() {
    let memory = Memory::default();
    let (ok, no) = (Reply::OK, Reply::from(Refusal::WrongType));
    let ran = [
        (Some("get"), (ok.clone(), After::Open)),
        (Some("blpop"), (ok, After::Open)),
        (None, (no.clone(), After::Open)),
        (Some("get"), (no, After::Open)),
    ];
    let took = Duration::from_micros(400);
    let named = ran.iter().map(|(name, ran)| (&ran.0, (*name, None)));
    count(&memory, named, took);
    let (answered, share) = (Ended::Answered(0), Duration::from_micros(100));
    let failed = Refusal::WrongType.ended();
    assert_eq!(
        memory.counted(),
        [
            ("get", times(share, &[answered.clone(), failed])),
            ("blpop", times(Duration::ZERO, &[answered])),
        ]
    );
}

#[test]
fn what_arrives_is_counted_on_the_keys_it_ran_on() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut connection = Connection::new(&memory, &server, 1);
    let mut arrived = Reader::default();
    arrived.push(b"SET k v\r\nGet k\r\nNOSUCH k\r\nQUIT\r\nGET k\r\n");
    let mut replies = Vec::new();
    let after = run(
        &mut connection,
        &mut arrived,
        &mut replies,
        &mut Patience::default(),
    )
    .now_or_never();
    assert_eq!(after.unwrap().unwrap(), After::Close);
    let names: Vec<_> = memory.counted().into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        ["set", "get", "quit"],
        "what did not run is not there"
    );
}

//= docs/queries.md#see-the-values-for-a-while
//# A Redis command shows with its arguments, but `AUTH` and `HELLO` never do.
#[test]
fn commands_are_told_with_their_values_where_somebody_asked_for_them() {
    let (memory, server) = (Memory::revealing(), Server::default());
    let mut connection = Connection::new(&memory, &server, 1);
    let mut arrived = Reader::default();
    arrived.push(b"SET k v\r\nGET a\r\nLPUSH k a\r\nLPUSH l a\r\nLPUSH k b\r\n");
    arrived.push(b"HELLO 3 AUTH me secret\r\n");
    let mut replies = Vec::new();
    let after = run(
        &mut connection,
        &mut arrived,
        &mut replies,
        &mut Patience::default(),
    )
    .now_or_never();
    assert_eq!(after.unwrap().unwrap(), After::Open);
    let told = memory.counted().into_iter();
    let told: Vec<_> = told
        .map(|(name, times)| (name, format!("{times:?}")))
        .collect();
    let said = |name: &str| {
        let (_, told) = told.iter().find(|(known, _)| *known == name).unwrap();
        told.split_once("said: ")
            .unwrap()
            .1
            .trim_end_matches(" }")
            .to_owned()
    };
    assert_eq!(said("set"), r#"Some("SET k v")"#);
    assert_eq!(said("get"), r#"Some("GET a")"#);
    assert_eq!(said("lpush"), r#"Some("LPUSH k a")"#);
    assert_eq!(said("hello"), "None", "a password");
}

#[test]
fn of_those_with_one_name_the_first_that_failed_is_told() {
    let memory = Memory::revealing();
    let (ok, no) = (Reply::OK, Reply::from(Refusal::WrongType));
    let ran = [("get a", &ok), ("get b", &no), ("get c", &no)];
    let ran = ran.map(|(said, reply)| (said, (reply.clone(), After::Open)));
    let named = ran
        .iter()
        .map(|(said, ran)| (&ran.0, (Some("get"), Some((*said).to_owned()))));
    count(&memory, named, Duration::ZERO);
    let mut expected = Times::none(Duration::ZERO);
    expected.add(Ended::Answered(0));
    expected.add_said(Refusal::WrongType.ended(), Some("get b".to_owned()));
    expected.add(Refusal::WrongType.ended());
    assert_eq!(memory.counted(), [("get", expected)]);
}

/// Reads from `stream` until it has `expected`, or the stream ends.
async fn read_to(stream: &mut TcpStream, expected: &str) -> String {
    let mut read = Vec::new();
    let mut buffer = [0_u8; 256];
    while read.len() < expected.len() {
        let length = stream.read(&mut buffer).await.expect("read");
        let Some(bytes) = buffer.get(..length).filter(|bytes| !bytes.is_empty()) else {
            break;
        };
        read.extend_from_slice(bytes);
    }
    String::from_utf8(read).expect("text")
}

/// Lets in whoever comes.
fn open() -> Guard {
    Guard::new(Guests::Anyone, None)
}

#[test]
fn clients_are_answered_over_tcp_until_they_quit() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("runtime");
    // A server that answers nothing must fail the test, not hang it.
    let served = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(serve(
                listener,
                Arc::new(Databases::new(Memory::default())),
                (Arc::default(), open()),
            ));
            let mut first = TcpStream::connect(addr).await.expect("connect");
            first
                .write_all(b"SET k v\r\nGET k\r\n")
                .await
                .expect("write");
            let set_and_got = "+OK\r\n$1\r\nv\r\n";
            assert_eq!(
                read_to(&mut first, set_and_got).await,
                set_and_got,
                "pipelined"
            );
            let mut second = TcpStream::connect(addr).await.expect("connect");
            second.write_all(b"GET k\r\nQUIT\r\n").await.expect("write");
            let got_and_quit = "$1\r\nv\r\n+OK\r\n";
            assert_eq!(
                read_to(&mut second, got_and_quit).await,
                got_and_quit,
                "the same keys"
            );
            let mut rest = Vec::new();
            let closed =
                tokio::time::timeout(Duration::from_secs(5), second.read_to_end(&mut rest));
            assert_eq!(
                closed.await.expect("in time").expect("read"),
                0,
                "closed after QUIT"
            );
            server.abort();
        })
        .await
    });
    assert!(served.is_ok(), "answered in time");
}

/// Publishes on `news` over `stream`: the reply.
async fn published(stream: &mut TcpStream) -> String {
    stream
        .write_all(b"PUBLISH news again\r\n")
        .await
        .expect("write");
    read_to(stream, ":0\r\n").await
}

#[test]
fn listeners_hear_what_is_published_as_it_is() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("runtime");
    // A server that sends nothing must fail the test, not hang it.
    let served = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(serve(
                listener,
                Arc::new(Databases::new(Memory::default())),
                (Arc::default(), open()),
            ));
            let mut hearer = TcpStream::connect(addr).await.expect("connect");
            hearer
                .write_all(b"SUBSCRIBE news\r\n")
                .await
                .expect("write");
            let subscribed = "*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n";
            assert_eq!(
                read_to(&mut hearer, subscribed).await,
                subscribed,
                "subscribed"
            );
            let mut publisher = TcpStream::connect(addr).await.expect("connect");
            publisher
                .write_all(b"PUBLISH news hi\r\n")
                .await
                .expect("write");
            assert_eq!(read_to(&mut publisher, ":1\r\n").await, ":1\r\n", "one");
            let message = "*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$2\r\nhi\r\n";
            assert_eq!(
                read_to(&mut hearer, message).await,
                message,
                "heard unasked"
            );
            drop(hearer);
            // The server forgets the listener once it sees it gone: each
            // round trip lets it look, and the timeout bounds the rounds.
            while published(&mut publisher).await != ":0\r\n" {}
            server.abort();
        })
        .await
    });
    assert!(served.is_ok(), "heard in time");
}

//= docs/protection.md#connections
//# **Clients that stand still are let go.**
#[tokio::test(start_paused = true)]
async fn a_client_that_sends_half_a_request_is_let_go_and_a_quiet_one_is_not() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let databases = Arc::new(Databases::new(Memory::default()));
    let _server = tokio::spawn(serve(listener, databases, (Arc::default(), open())));
    let [mut half, mut quiet] = [
        TcpStream::connect(addr).await.expect("connect"),
        TcpStream::connect(addr).await.expect("connect"),
    ];
    half.write_all(b"PING\r\n*2\r\n").await.expect("write");
    let began = tokio::time::Instant::now();
    let whole = read_to(&mut half, "+PONG\r\n").await;
    assert_eq!(whole, "+PONG\r\n", "it is answered");
    // A byte more buys next to no time.
    tokio::time::sleep(Patience::MOST / 2).await;
    half.write_all(b"$").await.expect("write");
    let mut heard = Vec::new();
    let ended = tokio::time::timeout(3 * Patience::MOST, half.read_to_end(&mut heard));
    let _length = ended.await.expect("in time").expect("read");
    assert!(heard.is_empty(), "{heard:?}");
    let lasted = began.elapsed();
    assert!(lasted >= Patience::MOST, "it had that long: {lasted:?}");
    assert!(lasted * 5 < Patience::MOST * 6, "no longer: {lasted:?}");

    quiet.write_all(b"PING\r\n").await.expect("write");
    let answered = tokio::time::timeout(Patience::MOST, read_to(&mut quiet, "+PONG\r\n"));
    assert_eq!(answered.await.expect("in time"), "+PONG\r\n");
}

//= docs/protection.md#memory-for-requests
//# **A request that finds no room is refused**, with `503` over HTTP and
//# `OOM` over Redis
#[tokio::test]
async fn a_client_that_sends_too_much_unanswered_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let mut client = TcpStream::connect(listener.local_addr().expect("addr"))
        .await
        .expect("connect");
    let guest = Door::new(listener).next().await;
    let (databases, server) = (Databases::new(Memory::default()), Server::default());
    let store = Store::of(2000);
    let from = Origin {
        network: None,
        load: Load::within(&store, None),
        id: 1,
    };
    let answering = answer((guest, from), &databases, (&server, &Guests::Anyone));
    let sent = async move {
        let mut heard = String::new();
        client
            .write_all(b"SET k v\r\n*2\r\n$3\r\nGET\r\n$1500\r\n")
            .await?;
        assert_eq!(read_to(&mut client, "+OK\r\n").await, "+OK\r\n");
        // Those that did not come do not count, those that did do.
        client.write_all(&[b'k'; 900]).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        client.write_all(&[b'k'; 200]).await?;
        let _length = client.read_to_string(&mut heard).await?;
        Ok::<_, std::io::Error>(heard)
    };
    let (answered, heard) = tokio::join!(answering, sent);
    answered.expect("answered");
    let heard = heard.expect("told");
    assert!(heard.starts_with("-OOM "), "{heard}");
}
