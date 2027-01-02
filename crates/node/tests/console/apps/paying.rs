//! Apps that ask another server and await its answer before they reply.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use super::super::{ANSWER_TIMEOUT, Console, daemon, key_of};
use super::{
    Four, GUEST, WEB_GUEST, ask_for, committee_of_one, http, on_ledger, peer_of, principal_of,
    registered_committee_with, split_ledger, took,
};

/// A request for a payment, which waits for its answer.
struct Order {
    /// What the app sent, head and body.
    asked: String,
    stream: TcpStream,
}

impl Order {
    /// Reads the request that comes on `stream`.
    fn read(mut stream: TcpStream) -> Self {
        let (mut asked, mut buffer) = (String::new(), [0; 1024]);
        while asked
            .split_once("\r\n\r\n")
            .is_none_or(|(head, body)| body.is_empty() && !head.starts_with("GET "))
        {
            let read = stream.read(&mut buffer).unwrap();
            asked.push_str(std::str::from_utf8(buffer.get(..read).unwrap()).unwrap());
        }
        Self { asked, stream }
    }

    /// Says that it is paid.
    fn pay(mut self) {
        let paid = b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\npaid";
        let _sent = self.stream.write_all(paid);
    }
}

/// A server on this machine that is asked for payments: its port, and each
/// request as it comes.
fn till() -> (u16, Receiver<Order>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (told, asked) = channel();
    let _serving = thread::spawn(move || {
        for stream in listener.incoming() {
            let (stream, told) = (stream.unwrap(), told.clone());
            let _reading = thread::spawn(move || told.send(Order::read(stream)));
        }
    });
    (port, asked)
}

/// The next `count` requests, none of them answered yet.
fn orders(asked: &Receiver<Order>, count: usize) -> Vec<Order> {
    let next = || asked.recv_timeout(ANSWER_TIMEOUT).unwrap();
    std::iter::repeat_with(next).take(count).collect()
}

/// A node whose default space has the handler as the app `web`, which may ask
/// the server at `port`, and where it serves HTTP.
fn selling(dir: &std::path::Path, port: u16) -> (Console, String) {
    started(dir, port, &[])
}

/// The same, which the client of `key` may join.
fn selling_to(dir: &std::path::Path, port: u16, key: &str) -> (Console, String) {
    started(dir, port, &["--client", key])
}

fn started(dir: &std::path::Path, port: u16, more: &[&str]) -> (Console, String) {
    let args = "--id 1 --listen 127.0.0.1:0 --http 127.0.0.1:0 --found";
    let args: Vec<_> = args.split(' ').chain(more.iter().copied()).collect();
    let mut console = Console::start(&args, dir);
    let calling = console.read(1);
    let addr = calling.strip_prefix("calling apps over HTTP at http://");
    let addr = addr.unwrap_or_else(|| panic!("calling: {calling:?}"));
    let install = format!("install default web {WEB_GUEST}");
    let installs = "ok: default's shards install it";
    drop(ask_for(&mut console, &install, 1, installs));
    let calls = format!("outcalls default 127.0.0.1:{port} models.internal");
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
    let (port, asked) = till();
    let (console, addr) = selling(dir.path(), port);
    one_pays((&addr, "default"), (port, &asked));
    assert!(console.quit().is_empty(), "nothing more");
}

/// The count that each reads is on the first shard, and the seats on the second.
#[test]
fn of_all_who_want_a_seat_on_another_shard_only_one_pays() {
    let dir = tempfile::tempdir().unwrap();
    let (port, asked) = till();
    let (mut console, addr) = selling(dir.path(), port);
    drop(ask_for(&mut console, "split app/web/m", 1, "ok"));
    one_pays((&addr, "default"), (port, &asked));
    assert!(console.quit().is_empty(), "nothing more");
}

/// Asserts that of many who want to buy a few seats of `space` at `addr`, one pays for
/// each, as the server at `port` is `asked`.
fn one_pays((addr, space): (&str, &str), (port, asked): (u16, &Receiver<Order>)) {
    let url = format!("http://127.0.0.1:{port}/pay");
    let buys = |seat: u32| http(addr, "POST", &format!("/{space}/web/buy/{seat}"), &url);
    let came: Vec<(u32, String)> = thread::scope(|all| {
        let (buys, mut buyers) = (&buys, Vec::new());
        for buyer in 0..12 {
            let seat = buyer % 3;
            buyers.push(all.spawn(move || (seat, buys(seat))));
        }
        let first = orders(asked, 3);
        let more = asked.recv_timeout(Duration::from_millis(300));
        assert!(more.is_err(), "nobody pays for what another is buying");
        let head = first.first().unwrap().asked.to_ascii_lowercase();
        assert!(head.starts_with("post /pay http/1.1\r\n"), "{head}");
        assert!(head.contains("idempotency-key: "), "{head}");
        first.into_iter().for_each(Order::pay);
        let buyers = buyers.into_iter().map(|buyer| buyer.join().unwrap());
        buyers.collect()
    });
    let mut sold = BTreeMap::<u32, u32>::new();
    for (seat, reply) in &came {
        if reply.starts_with("HTTP/1.1 200 ") {
            assert!(reply.ends_with("\r\n\r\npaid"), "{reply}");
            let of_seat = sold.entry(*seat).or_default();
            *of_seat = of_seat.saturating_add(1);
        } else {
            assert!(reply.starts_with("HTTP/1.1 409 "), "{reply}");
        }
    }
    assert_eq!(sold, [(0, 1), (1, 1), (2, 1)].into(), "{came:?}");
    assert_eq!(asked.try_iter().count(), 0, "nobody paid for nothing");

    // Both are asked before either answers.
    let urls = format!("{url}\n{url}2");
    let asks = format!("/{space}/web/both");
    let both = thread::scope(|all| {
        let both = all.spawn(|| http(addr, "POST", &asks, &urls));
        orders(asked, 2).into_iter().for_each(Order::pay);
        both.join().unwrap()
    });
    assert!(both.ends_with("\r\n\r\npaid paid"), "{both}");

    // One that only reads asks too.
    let price = format!("/{space}/web/price/{port}");
    let told = thread::scope(|all| {
        let reader = all.spawn(|| http(addr, "GET", &price, ""));
        orders(asked, 1).into_iter().for_each(Order::pay);
        reader.join().unwrap()
    });
    assert!(told.ends_with("\r\n\r\npaid"), "{told}");
}

#[test]
fn who_leaves_after_they_paid_has_their_seat() {
    let dir = tempfile::tempdir().unwrap();
    let (port, asked) = till();
    let (mut console, addr) = selling(dir.path(), port);
    let url = format!("http://127.0.0.1:{port}/pay");
    let mut buyer = TcpStream::connect(&addr).unwrap();
    let length = url.len();
    let head =
        format!("POST /default/web/buy/1 HTTP/1.1\r\nhost: oleaph\r\ncontent-length: {length}");
    write!(buyer, "{head}\r\n\r\n{url}").unwrap();
    let order = orders(&asked, 1);
    drop(buyer);
    order.into_iter().for_each(Order::pay);
    let mut read = String::new();
    let is_written = console.rounds_until("keep", |_| {
        read = http(&addr, "POST", "/default/web/buy/1", &url);
        read.starts_with("HTTP/1.1 409 ")
    });
    assert!(is_written, "{read}");
    assert_eq!(asked.try_iter().count(), 0, "nobody else paid");
    assert!(console.quit().is_empty(), "nothing more");
}

/// The firing of a timer is a call too: it adds to the count, which the buyer
/// read.
//= docs/apps.md#await-the-answer
//# no other call writes a key that this one read or wrote, and none that may
//# write reads a key that this one wrote
#[test]
fn a_timer_waits_for_who_pays() {
    let dir = tempfile::tempdir().unwrap();
    let (port, asked) = till();
    let (mut console, addr) = selling(dir.path(), port);
    let url = format!("http://127.0.0.1:{port}/pay");
    let count = || http(&addr, "GET", "/default/web/count", "");
    thread::scope(|all| {
        let buyer = all.spawn(|| http(&addr, "POST", "/default/web/buy/1", &url));
        let order = orders(&asked, 1);
        let set = http(&addr, "POST", "/default/web/later", "1");
        assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
        let more = asked.recv_timeout(Duration::from_secs(1));
        assert!(more.is_err(), "nobody else pays meanwhile");
        assert!(count().ends_with("\r\n\r\n0"), "nothing was added yet");
        order.into_iter().for_each(Order::pay);
        assert!(buyer.join().unwrap().ends_with("\r\n\r\npaid"));
    });
    let rang = console.rounds_until("keep", |_| count().ends_with("\r\n\r\n10"));
    assert!(rang, "it fires then: {}", count());
    assert_eq!(asked.try_iter().count(), 0, "nobody paid for nothing");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/daemons.md#calling-an-app
//# The app can [await an answer](apps.md#await-the-answer) of another server here too.
#[test]
fn an_app_that_a_daemon_calls_pays_too() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (port, asked) = till();
    let (mut console, _addr) = selling_to(dir.path(), port, &key_of(afar.path()));
    let peer = peer_of(&mut console, &key_of(dir.path()));
    let url = format!("http://127.0.0.1:{port}/pay");
    let mut buyer = daemon::Buyer::start(afar.path(), &["--peer", &peer], ("web", &url));
    orders(&asked, 1).into_iter().for_each(Order::pay);
    assert_eq!(buyer.said(), "200 paid");
    assert_eq!(buyer.said(), "409 taken");
    assert_eq!(asked.try_iter().count(), 0, "it paid once");
    drop(buyer);
    assert!(console.quit().is_empty(), "nothing more");
}

/// A model is no till: nobody waits for who asks it, even of what they wrote.
//= docs/apps.md#ask-a-model
//# A call that asks a model waits at most 5 minutes in all, and nothing else
//# waits for it meanwhile.
//= docs/apps.md#ask-a-model
//# One server is asked once, by one node, and all replicas keep what the app
//# makes of the answer.
#[test]
fn nobody_waits_for_who_asks_a_model() {
    let (dir, lists) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (port, asked) = till();
    let list = lists.path().join("models");
    std::fs::write(&list, format!("tiny http://127.0.0.1:{port}/v1 secret\n")).unwrap();
    let more = ["--models", list.to_str().unwrap()];
    let (mut console, addr) = started(dir.path(), port, &more);
    let question = r#"{"model":"tiny","messages":[]}"#;
    thread::scope(|all| {
        let asking = all.spawn(|| http(&addr, "POST", "/default/web/ask/1", question));
        let order = orders(&asked, 1);
        let head = order.first().unwrap().asked.to_ascii_lowercase();
        let path = "post /v1/chat/completions http/1.1\r\n";
        assert!(head.starts_with(path), "{head}");
        assert!(head.contains("authorization: bearer secret\r\n"), "{head}");
        assert!(head.ends_with(&format!("\r\n\r\n{question}")), "{head}");
        let wrote = http(&addr, "POST", "/default/web/notes/1/0", "meanwhile");
        assert!(wrote.ends_with("\r\n\r\nkept"), "{wrote}");
        order.into_iter().for_each(Order::pay);
        let answer = asking.join().unwrap();
        assert!(answer.ends_with("\r\n\r\npaid"), "{answer}");
    });
    assert_eq!(asked.try_iter().count(), 0, "it is asked once");

    // What is sent after the call goes the same way.
    let install = format!("install default shop {GUEST}");
    let installs = "ok: default's shards install it";
    drop(ask_for(&mut console, &install, 1, installs));
    let fetch = "/default/shop/fetch?key=k&arg=http://models.internal/v1/models";
    let sent = super::http_until(&mut console, (&addr, "POST", fetch), "HTTP/1.1 200 ");
    assert!(sent.ends_with("\r\n\r\nasked"), "{sent}");
    assert_eq!(taken(&mut console, &addr, "default"), LISTED);
    assert!(console.quit().is_empty(), "nothing more");
}

/// What the app `shop` of `space` was told of the models.
fn taken(console: &mut Console, addr: &str, space: &str) -> String {
    let mut taken = String::new();
    let came = console.rounds_until("send", |_| {
        taken = http(addr, "POST", &format!("/{space}/shop/take?key=k"), "");
        taken.contains("\r\n\r\nctx ")
    });
    assert!(came, "{taken}");
    let (_, body) = taken.split_once("\r\n\r\n").unwrap();
    body.to_owned()
}

const LISTED: &str = "ctx 200 {\"data\":[{\"created\":0,\"id\":\"tiny\",\"object\":\"model\",\
    \"owned_by\":\"oleaph\"}],\"object\":\"list\"}";

/// Members that each asked would be told different things.
//= docs/apps.md#ask-a-model
//# In a `bft` space the handler gets `Forbidden`.
#[test]
fn an_app_on_a_bft_space_asks_no_model_yet() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "shop", GUEST]);
    assert_eq!(installed, took("shop", GUEST));
    let (done, said) = on_ledger(ours, &["outcalls", "models.internal"]);
    assert!(done, "{said}");
    let fetch = "/ledger/shop/fetch?key=k&arg=http://models.internal/v1/models";
    let sent = http(&addr, "POST", fetch, "");
    assert!(sent.ends_with("\r\n\r\nasked"), "{sent}");
    assert_eq!(taken(&mut console, &addr, "ledger"), "ctx Forbidden");
    assert!(console.quit().is_empty(), "nothing more");
}

/// The committee of a `bft` space sends the request, not the machine of the
/// daemon.
#[test]
fn an_app_of_a_bft_space_that_a_daemon_calls_pays_too() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ours = afar.path();
    let (port, asked) = till();
    let (mut console, _addr, charter) = committee_of_one(dir.path(), (ours, ours));
    let peer = peer_of(&mut console, &key_of(dir.path()));
    let ledger = |rest: &[&str]| on_ledger(("apps", ours, &charter), rest).0;
    assert!(ledger(&["install", "web", WEB_GUEST]), "installs");
    assert!(ledger(&["outcalls", &format!("127.0.0.1:{port}")]), "pays");
    let url = format!("http://127.0.0.1:{port}/pay");
    let joining = ["--peer", &peer, "--charter", &charter];
    let (mut buyer, principal) = daemon::Buyer::start_signing(ours, &joining, ("web.ledger", &url));
    assert!(ledger(&["daemons", &format!("buyer={principal}")]), "in");
    orders(&asked, 1).into_iter().for_each(Order::pay);
    assert_eq!(buyer.said(), "200 paid");
    assert_eq!(buyer.said(), "409 taken");
    assert_eq!(asked.try_iter().count(), 0, "it paid once");
    drop(buyer);
    assert!(console.quit().is_empty(), "nothing more");
}

/// Four nodes whose space `ledger` has the handler as the app `web`, which may ask
/// the server at `port`, and where each serves HTTP.
fn selling_together(four: &Four, port: u16) -> (Vec<Console>, Vec<String>) {
    let keys = tempfile::tempdir().unwrap();
    let controller = principal_of(keys.path());
    let lines = format!("shard 40\nspace 7 ledger\ncontroller {controller}\n");
    let more = std::array::from_fn(|_| vec!["--http", "127.0.0.1:0"]);
    let consoles = four.start(&lines, &key_of(keys.path()), more);
    let addrs = consoles.iter().map(|console| {
        let calling = console.read(1);
        let addr = calling.strip_prefix("calling apps over HTTP at http://");
        let addr = addr.unwrap_or_else(|| panic!("calling: {calling:?}"));
        addr.to_owned()
    });
    let addrs = addrs.collect();
    let [charter, ..] = four.each("charter");
    let ours = ("apps", keys.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "web", WEB_GUEST]);
    assert_eq!(installed, took("web", WEB_GUEST), "installs");
    let place = format!("127.0.0.1:{port}");
    let (done, said) = on_ledger(ours, &["outcalls", &place]);
    assert!(done, "{said}");
    (consoles, addrs)
}

/// What names the payment that `order` asks for.
fn key(order: &Order) -> String {
    let asked = order.asked.to_ascii_lowercase();
    let key = asked.split_once("idempotency-key: ").unwrap().1;
    key.split_once("\r\n").unwrap().0.to_owned()
}

/// A node that is the committee of the space `ledger` on two shards, which has the
/// handler as the app `web`, which may ask the server at `port`: where it serves
/// HTTP, and the charter of its registry.
///
/// The count is on the first shard, and all seats but the first on the second.
fn selling_across(
    (dir, client): (&std::path::Path, &std::path::Path),
    port: u16,
) -> (Console, String, String) {
    let (mut console, addr, [registry, file]) =
        registered_committee_with((dir, client), &["--found"]);
    let ledger = |rest: &[&str]| on_ledger(("apps", client, &registry), rest).0;
    assert!(ledger(&["install", "web", WEB_GUEST]), "installs");
    assert!(ledger(&["outcalls", &format!("127.0.0.1:{port}")]), "pays");
    for path in ["/ledger/web/count", "/ledger/web/notes/0/1"] {
        let set = http(&addr, "POST", path, "1");
        assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
    }
    let half = "app/web/notes\0\u{1}\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\u{1}";
    split_ledger(&mut console, dir, (&file, half));
    (console, addr, registry)
}

#[test]
fn of_all_who_want_a_seat_on_another_shard_of_a_bft_space_only_one_pays() {
    let (dir, client) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (port, asked) = till();
    let (console, addr, _registry) = selling_across((dir.path(), client.path()), port);
    one_pays((&addr, "ledger"), (port, &asked));
    assert!(console.quit().is_empty(), "nothing more");
}

/// The daemon makes the call across the shards itself, and the members go on with it
/// once the daemon is gone.
#[test]
fn what_a_daemon_paid_for_on_two_shards_is_done_without_it() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (ours, (port, asked)) = (afar.path(), till());
    let (mut console, addr, registry) = selling_across((dir.path(), ours), port);
    let peer = peer_of(&mut console, &key_of(dir.path()));
    let ledger = |rest: &[&str]| on_ledger(("apps", ours, &registry), rest).0;
    let url = format!("http://127.0.0.1:{port}/pay");
    let joining = ["--peer", &peer, "--charter", &registry];
    let (buyer, principal) = daemon::Buyer::start_signing(ours, &joining, ("web.ledger", &url));
    assert!(ledger(&["daemons", &format!("buyer={principal}")]), "in");
    let order = orders(&asked, 1);
    drop(buyer);
    order.into_iter().for_each(Order::pay);
    let mut read = String::new();
    let is_written = console.rounds_until("send", |_| {
        read = http(&addr, "POST", "/ledger/web/buy/1", &url);
        read.starts_with("HTTP/1.1 409 ")
    });
    assert!(is_written, "{read}");
    assert_eq!(asked.try_iter().count(), 0, "nobody else paid");
    assert!(console.quit().is_empty(), "nothing more");
}

/// More than one member sends each payment, all with the same key.
//= docs/apps.md#await-the-answer
//# In a `bft` space the members of the committee send the request, each with the same
//# `Idempotency-Key`, and the app gets the response that `f + 1` of them agree on
#[test]
fn of_all_who_want_a_seat_on_a_bft_space_only_one_pays() {
    let four = Four::new();
    let (port, asked) = till();
    let (mut consoles, addrs) = selling_together(&four, port);
    let url = format!("http://127.0.0.1:{port}/pay");
    let buy =
        |(addr, seat): (&str, u32)| http(addr, "POST", &format!("/ledger/web/buy/{seat}"), &url);
    let replies: Vec<String> = thread::scope(|all| {
        let (mut buyers, buy) = (Vec::new(), &buy);
        for seat in 0..3 {
            for addr in &addrs {
                buyers.push(all.spawn(move || buy((addr, seat))));
            }
        }
        let first = orders(&asked, 6);
        let more = asked.recv_timeout(Duration::from_millis(300));
        assert!(more.is_err(), "nobody pays for what another is buying");
        let keys: BTreeSet<_> = first.iter().map(key).collect();
        assert_eq!(keys.len(), 3, "{keys:?}");
        first.into_iter().for_each(Order::pay);
        buyers
            .into_iter()
            .map(|buyer| buyer.join().unwrap())
            .collect()
    });
    let paid = replies
        .iter()
        .filter(|reply| reply.ends_with("\r\n\r\npaid"));
    let taken = replies
        .iter()
        .filter(|reply| reply.starts_with("HTTP/1.1 409 "));
    assert_eq!((paid.count(), taken.count()), (3, 9), "{replies:?}");
    assert_eq!(asked.try_iter().count(), 0, "nobody paid for nothing");

    // A timer that fires while somebody buys waits for them.
    let count = |addr: &str| http(addr, "GET", "/ledger/web/count", "");
    thread::scope(|all| {
        let buyer = all.spawn(|| buy((&addrs[0], 3)));
        let pays = orders(&asked, 2);
        let set = http(&addrs[1], "POST", "/ledger/web/later", "1");
        assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
        pays.into_iter().for_each(Order::pay);
        assert!(buyer.join().unwrap().ends_with("\r\n\r\npaid"));
    });
    let mut said = String::new();
    let rang = consoles[0].rounds_until("send", |_| {
        said = count(&addrs[2]);
        said.ends_with("\r\n\r\n10")
    });
    assert!(rang, "it fires then: {said}");

    // One that only reads asks too.
    let price = format!("/ledger/web/price/{port}");
    let told = thread::scope(|all| {
        let reader = all.spawn(|| http(&addrs[3], "GET", &price, ""));
        orders(&asked, 2).into_iter().for_each(Order::pay);
        reader.join().unwrap()
    });
    assert!(told.ends_with("\r\n\r\npaid"), "{told}");
    for console in consoles {
        assert!(console.quit().is_empty(), "nothing more");
    }
}
