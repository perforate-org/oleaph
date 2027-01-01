//! Apps that ask another server and await its answer before they reply.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use super::super::{ANSWER_TIMEOUT, Console};
use super::{WEB_GUEST, ask_for, committee_of_one, http, on_ledger, took};

/// A server on this machine that takes every payment in `takes`, and tells of
/// each request as it comes: its port.
fn till(takes: Duration) -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (told, asked) = channel();
    let _serving = thread::spawn(move || {
        for stream in listener.incoming() {
            let (stream, told) = (stream.unwrap(), told.clone());
            let _paying = thread::spawn(move || pays(stream, takes, &told));
        }
    });
    (port, asked)
}

/// Answers the request that comes on `stream`.
fn pays(mut stream: TcpStream, takes: Duration, told: &Sender<String>) {
    let (mut asked, mut buffer) = (String::new(), [0; 1024]);
    while asked
        .split_once("\r\n\r\n")
        .is_none_or(|(_, body)| body.is_empty())
    {
        let read = stream.read(&mut buffer).unwrap();
        asked.push_str(std::str::from_utf8(buffer.get(..read).unwrap()).unwrap());
    }
    let _heard = told.send(asked);
    thread::sleep(takes);
    let _sent = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\npaid");
}

/// A node whose default space has the handler as the app `web`, which may ask
/// the server at `port`, and where it serves HTTP.
fn selling(dir: &std::path::Path, port: u16) -> (Console, String) {
    let args = "--id 1 --listen 127.0.0.1:0 --http 127.0.0.1:0 --found";
    let args: Vec<_> = args.split(' ').collect();
    let mut console = Console::start(&args, dir);
    let calling = console.read(1);
    let addr = calling.strip_prefix("calling apps over HTTP at http://");
    let addr = addr.unwrap_or_else(|| panic!("calling: {calling:?}"));
    let install = format!("install default web {WEB_GUEST}");
    let installs = "ok: default's shards install it";
    drop(ask_for(&mut console, &install, 1, installs));
    let calls = format!("outcalls default 127.0.0.1:{port}");
    drop(ask_for(&mut console, &calls, 1, "ok"));
    // See `an_app_calls_out_where_its_space_lets_it_and_takes_the_answer`.
    console.after("keep");
    console.after("keep");
    let greeted = super::http_until(
        &mut console,
        (addr, "GET", "/default/web/"),
        "HTTP/1.1 200 ",
    );
    assert!(greeted.ends_with("hello"), "{greeted}");
    (console, addr.to_owned())
}

//= docs/apps.md#await-the-answer
//# So of all who want the same seat above, one pays.
#[test]
fn of_all_who_want_a_seat_only_one_pays() {
    let dir = tempfile::tempdir().unwrap();
    let (port, asked) = till(Duration::from_millis(300));
    let (console, addr) = selling(dir.path(), port);
    let url = format!("http://127.0.0.1:{port}/pay");
    let buys = |seat: u32| http(&addr, "POST", &format!("/default/web/buy/{seat}"), &url);
    let came: Vec<(u32, String)> = thread::scope(|all| {
        let buyers = (0..12).map(|buyer| {
            let seat = buyer % 3;
            all.spawn(move || (seat, buys(seat)))
        });
        let buyers: Vec<_> = buyers.collect();
        let buyers = buyers.into_iter().map(|buyer| buyer.join().unwrap());
        buyers.collect()
    });
    let mut sold = BTreeMap::<u32, u32>::new();
    for (seat, reply) in &came {
        if reply.starts_with("HTTP/1.1 200 ") {
            assert!(reply.ends_with("\r\n\r\npaid"), "{reply}");
            *sold.entry(*seat).or_default() += 1;
        } else {
            assert!(reply.starts_with("HTTP/1.1 409 "), "{reply}");
        }
    }
    assert_eq!(sold, [(0, 1), (1, 1), (2, 1)].into(), "{came:?}");
    let orders: Vec<_> = asked.try_iter().collect();
    assert_eq!(orders.len(), 3, "nobody paid for nothing: {orders:?}");
    let first = orders[0].to_ascii_lowercase();
    assert!(first.starts_with("post /pay http/1.1\r\n"), "{first}");
    assert!(first.contains("idempotency-key: "), "{first}");

    // Two at once take as long as one.
    let both = http(
        &addr,
        "POST",
        "/default/web/both",
        &format!("{url}\n{url}2"),
    );
    assert!(both.ends_with("\r\n\r\npaid paid"), "{both}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn who_leaves_after_they_paid_has_their_seat() {
    let dir = tempfile::tempdir().unwrap();
    let (port, asked) = till(Duration::from_millis(300));
    let (mut console, addr) = selling(dir.path(), port);
    let url = format!("http://127.0.0.1:{port}/pay");
    let mut buyer = TcpStream::connect(&addr).unwrap();
    let length = url.len();
    let head =
        format!("POST /default/web/buy/1 HTTP/1.1\r\nhost: oleaph\r\ncontent-length: {length}");
    write!(buyer, "{head}\r\n\r\n{url}").unwrap();
    let _paid = asked.recv_timeout(ANSWER_TIMEOUT).unwrap();
    drop(buyer);
    let mut read = String::new();
    let is_written = console.rounds_until("keep", |_| {
        read = http(&addr, "POST", "/default/web/buy/1", &url);
        read.starts_with("HTTP/1.1 409 ")
    });
    assert!(is_written, "{read}");
    assert_eq!(asked.try_iter().count(), 0, "nobody else paid");
    assert!(console.quit().is_empty(), "nothing more");
}

/// What the members of a committee would each be answered may differ.
//= docs/apps.md#await-the-answer
//# It works only while the app answers an HTTP request, on one shard of a
//# `cft` space.
#[test]
fn an_app_on_a_bft_space_is_told_to_ask_for_a_reply_instead() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "web", WEB_GUEST]);
    assert_eq!(installed, took("web", WEB_GUEST));
    let url = "http://127.0.0.1:1/pay";
    let refused = http(&addr, "POST", "/ledger/web/buy/1", url);
    assert!(refused.starts_with("HTTP/1.1 500 "), "{refused}");
    assert!(console.quit().is_empty(), "nothing more");
}
