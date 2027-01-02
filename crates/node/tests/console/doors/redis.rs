//! Redis clients served from inside a node: commands, databases, a
//! Redis Cluster's routing, and messages published across nodes.

use std::fs;
use std::io::{Read, Write};
use std::time::Duration;

use super::postgres::{certified, encrypted, told, until};
use super::{ANSWER_TIMEOUT, Console, ask_for, key_of, own_addr};

/// Sends `asked` to the Redis server at `addr`, and checks that it answers
/// `expected`.
pub(crate) fn talk(addr: &str, asked: &str, expected: &str) {
    Talking::to(addr).says(asked, expected);
}

/// A connection to a Redis server.
pub(crate) struct Talking(std::net::TcpStream);

impl Talking {
    fn to(addr: &str) -> Self {
        let stream = std::net::TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
        Self(stream)
    }

    /// One that is to hear of changes of what it reads.
    fn keeping(addr: &str) -> Self {
        let mut reader = Self::to(addr);
        let hello = "HELLO 3\r\nCLIENT TRACKING ON\r\nPING\r\n";
        let _hello = reader.ask(hello, |answered| answered.ends_with(b"+OK\r\n+PONG\r\n"));
        reader
    }

    /// Sends `asked`, and reads until `is_all` of the answer is there.
    fn ask(&mut self, asked: &str, is_all: impl Fn(&[u8]) -> bool) -> String {
        self.0.write_all(asked.as_bytes()).unwrap();
        let mut answered = Vec::new();
        let mut buffer = [0_u8; 64];
        while !is_all(&answered) {
            let length = self.0.read(&mut buffer).unwrap();
            assert!(length > 0, "closed early: {answered:?}");
            answered.extend_from_slice(buffer.get(..length).unwrap());
        }
        String::from_utf8(answered).unwrap()
    }

    /// Sends `asked`, and checks that it hears `expected`.
    fn says(&mut self, asked: &str, expected: &str) {
        let answered = self.ask(asked, |answered| answered.len() >= expected.len());
        assert_eq!(answered, expected, "answered");
    }
}

/// Waits until the meta shard records that node 1 serves Redis clients
/// at `addr`, with its name behind it if it has one, as the node's beats tell
/// it.
fn announced(console: &mut Console, addr: &str) {
    let expected = format!("n1 {addr}");
    let mut gateways = String::new();
    assert!(
        console.rounds_until("beat", |console| {
            gateways = console.ask("gateways", 1);
            gateways == expected
        }),
        "gateways: {gateways}"
    );
}

#[test]
fn a_node_serves_redis_clients_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let serving = console.read(1);
    let addr = serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned();
    let addr = addr.as_str();
    // The meta shard records where it serves them, once it has a leader.
    announced(&mut console, addr);
    // It answers once the cluster has a leader and names the space.
    talk(
        addr,
        concat!(
            "SET k v\r\nGET k\r\nINCR n\r\nMGET k n\r\nHSET h f x\r\nHGETALL h\r\n",
            "ZADD z 2 a 1 b\r\nZRANGE z 0 -1 WITHSCORES\r\nZCOUNT z (1 +inf\r\n",
        ),
        concat!(
            "+OK\r\n$1\r\nv\r\n:1\r\n*2\r\n$1\r\nv\r\n$1\r\n1\r\n:1\r\n*2\r\n$1\r\nf\r\n$1\r\nx\r\n",
            ":2\r\n*4\r\n$1\r\nb\r\n$1\r\n1\r\n$1\r\na\r\n$1\r\n2\r\n:1\r\n",
        ),
    );
    // Each command is counted by its name.
    let counted = console.ask("statements default --most 9", 10);
    for name in ["set", "get", "hset", "zrange"] {
        let mut lines = counted.lines();
        let is_there = lines.any(|line| line.ends_with(&format!("redis  {name}")));
        assert!(is_there, "{name}: {counted}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/redis.md#copies-that-a-client-keeps
//# Whenever a key that it
//# read may hold another value, it is sent `invalidate` with the name of the key.
/// The client writes some of them itself, and hears of that too.
#[test]
fn a_redis_client_hears_once_that_what_it_read_changed() {
    let dir = tempfile::tempdir().unwrap();
    let options = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--redis",
        "127.0.0.1:0",
        "--found",
    ];
    let console = Console::start(&options, dir.path());
    let addr = serving(&console);
    let mut reader = hears_of_changes(&addr);
    reader.says("SET n 1 PX 700\r\n", &format!("+OK\r\n{}", invalid("n")));
    reader.says("GET n\r\n", "$1\r\n1\r\n");
    reader.says("", &invalid("n"));
    reader.says("GET n\r\n", "_\r\n");
    assert!(console.quit().is_empty(), "nothing more");
}

/// What a client is sent once `name` may hold another value.
fn invalid(name: &str) -> String {
    let length = name.len();
    format!(">2\r\n$10\r\ninvalidate\r\n*1\r\n${length}\r\n{name}\r\n")
}

/// Checks that a client of the server at `addr`, which watches nothing, is not
/// left with what it keeps: that `none` holds nothing.
pub(crate) fn hears_at_once(addr: &str) {
    let said = format!("_\r\n{}", invalid("none"));
    Talking::keeping(addr).says("GET none\r\n", &said);
}

/// Has a client of the server at `addr` keep what it reads, and checks that it
/// hears of what others change. It keeps that `n` holds nothing.
pub(crate) fn hears_of_changes(addr: &str) -> Talking {
    // The first commands wait until the cluster has a leader.
    talk(addr, "SET a 1\r\nHSET h f x\r\n", "+OK\r\n:1\r\n");
    let mut reader = Talking::keeping(addr);
    reader.says(
        "GET a\r\nHGET h f\r\nGET n\r\n",
        "$1\r\n1\r\n$1\r\nx\r\n_\r\n",
    );
    talk(addr, "SET a 2\r\nSET a 3\r\n", "+OK\r\n+OK\r\n");
    reader.says("", &invalid("a"));
    talk(addr, "HSET h g y\r\n", ":1\r\n");
    reader.says("", &invalid("h"));
    reader
}

//= docs/redis.md#redis-clients
//# `--redis-db <n>=<name>` adds other spaces, for `SELECT <n>`
#[test]
fn a_redis_client_selects_a_space_by_its_number() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis",
            "127.0.0.1:0",
            "--redis-db",
            "2=games",
            "--found",
        ],
        dir.path(),
    );
    let addr = serving(&console);
    // The node serves Redis clients once the cluster names every
    // space they may select.
    drop(ask_for(
        &mut console,
        "space games cft",
        1,
        "ok: games starts as",
    ));
    talk(
        &addr,
        "SET k zero\r\nSELECT 2\r\nGET k\r\nSET k two\r\nSELECT 1\r\nGET k\r\nSELECT 0\r\nGET k\r\n",
        "+OK\r\n+OK\r\n$-1\r\n+OK\r\n-ERR DB index is out of range\r\n$3\r\ntwo\r\n+OK\r\n$4\r\nzero\r\n",
    );
    // Each connection starts in database 0.
    talk(&addr, "GET k\r\n", "$4\r\nzero\r\n");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_serves_redis_clients_as_a_node_of_a_redis_cluster() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis-cluster",
            "127.0.0.1:0",
            "--redis-cluster-name",
            "n1.db",
            "--found",
        ],
        dir.path(),
    );
    let serving = console.read(1);
    let addr = serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned();
    let addr = addr.as_str();
    announced(&mut console, &format!("{addr} n1.db"));
    // `foo` and `bar` fall in different slots; the node owns them all.
    let port: u32 = addr.rsplit(':').next().unwrap().parse().unwrap();
    let nodes = format!(
        "{:040x} {addr}@{},n1.db myself,master - 0 0 1 connected 0-16383\n",
        1,
        port + 10_000
    );
    talk(
        addr,
        "CLUSTER KEYSLOT foo\r\nSET foo 1\r\nGET foo\r\nMGET foo bar\r\nCLUSTER NODES\r\n",
        &format!(
            ":12182\r\n+OK\r\n$1\r\n1\r\n-CROSSSLOT Keys in request don't hash to the same slot\r\n${}\r\n{nodes}\r\n",
            nodes.len()
        ),
    );
    // The node counts what each shard it holds answers.
    let load = console.ask("load", 2);
    assert!(load.starts_with("s0 "), "{load}");
    assert!(load.contains("\ns1 "), "{load}");
    assert!(load.contains(" reads/s, "), "{load}");
    assert!(load.contains("; no even split"), "{load}");
    // The shard splits where a slot begins; the node leads both halves.
    let split = console.ask("split slot 5461", 1);
    assert!(split.starts_with("ok: s1 "), "{split}");
    assert!(split.contains("| s"), "{split}");
    let past = console.ask("split slot 16384", 1);
    assert!(past.starts_with("commands:"), "no such slot: {past}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Where the node `console` started serves Redis clients.
fn serving(console: &Console) -> String {
    let serving = console.read(1);
    serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned()
}

/// A connection to the Redis server at `addr` that listens on `channel`.
fn subscribed(addr: &str, channel: &str) -> std::net::TcpStream {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(stream, "SUBSCRIBE {channel}\r\n").unwrap();
    let confirmed = format!(
        "*3\r\n$9\r\nsubscribe\r\n${}\r\n{channel}\r\n:1\r\n",
        channel.len()
    );
    let mut read = vec![0_u8; confirmed.len()];
    Read::read_exact(&mut stream, &mut read).unwrap();
    assert_eq!(String::from_utf8(read).unwrap(), confirmed, "subscribed");
    stream
}

/// Nodes that start with `options`, of which the first founds the cluster and
/// the others follow it, each in one of `dirs`.
pub(super) fn cluster<const N: usize>(
    dirs: &[tempfile::TempDir; N],
    options: &[&str],
) -> [Console; N] {
    let mut ids = 1_u64..;
    let nodes = dirs.each_ref().map(|dir| {
        let listen = own_addr();
        (ids.next().unwrap(), listen, key_of(dir.path()), dir)
    });
    let start = |(id, listen, _, dir): &(u64, String, String, &tempfile::TempDir)| {
        let others = nodes.iter().filter(|(other, ..)| other != id);
        let others: Vec<_> = others
            .map(|(node, place, key, _)| format!("{node}={place},{key}"))
            .collect();
        let id = id.to_string();
        let mut args = vec!["--id", &id, "--listen", listen];
        args.extend(options);
        for other in &others {
            args.extend(["--peer", other.as_str()]);
        }
        if id == "1" {
            args.push("--found");
        }
        Console::start(&args, dir.path())
    };
    // The founder starts last: it finds the others there.
    let mut started: Vec<_> = nodes.iter().rev().map(start).collect();
    std::array::from_fn(|_| started.pop().unwrap())
}

#[test]
fn a_message_published_at_one_node_reaches_listeners_at_the_others() {
    let dirs = std::array::from_fn(|_| tempfile::tempdir().unwrap());
    let [mut first, second, third] = cluster(&dirs, &["--redis", "127.0.0.1:0"]);
    let addrs: Vec<String> = [&first, &second, &third].map(serving).into();
    // The two that joined follow the first: neither leads a shard.
    let mut listener = subscribed(&addrs[2], "news");
    let mut publisher = std::net::TcpStream::connect(&addrs[1]).unwrap();
    publisher.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    let message = "*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$2\r\nhi\r\n";
    listener
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let mut heard = Vec::new();
    // A node spreads to the others once the cluster has a leader, and it
    // learned where they serve, as their beats tell the meta shard.
    assert!(
        first.rounds_until("beat", |_| {
            publisher.write_all(b"PUBLISH news hi\r\n").unwrap();
            let mut replied = [0_u8; 4];
            Read::read_exact(&mut publisher, &mut replied).unwrap();
            assert_eq!(&replied, b":0\r\n", "none listens at the second");
            let mut buffer = [0_u8; 256];
            if let Ok(length) = Read::read(&mut listener, &mut buffer) {
                heard.extend_from_slice(buffer.get(..length).unwrap());
            }
            String::from_utf8_lossy(&heard).contains(message)
        }),
        "heard {heard:?}"
    );
    for console in [first, second, third] {
        drop(console.quit());
    }
}

#[test]
fn a_blocked_pop_wakes_as_soon_as_another_client_pushes() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let addr = serving(&console);
    announced(&mut console, &addr);
    talk(&addr, "BLPOP none 0.2\r\n", "*-1\r\n");
    let mut blocked = std::net::TcpStream::connect(&addr).unwrap();
    blocked.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    blocked.write_all(b"BLPOP jobs 20\r\n").unwrap();
    // The pop finds the list empty and waits: nothing comes back yet.
    blocked
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut early = [0_u8; 1];
    let waiting = blocked.peek(&mut early).unwrap_err();
    assert_eq!(waiting.kind(), std::io::ErrorKind::WouldBlock, "it waits");
    // The write wakes it: it answers well before the two seconds it
    // waits before it tries again.
    blocked
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    talk(&addr, "RPUSH jobs one\r\n", ":1\r\n");
    let expected = "*2\r\n$4\r\njobs\r\n$3\r\none\r\n";
    let mut read = vec![0_u8; expected.len()];
    Read::read_exact(&mut blocked, &mut read).unwrap();
    assert_eq!(String::from_utf8(read).unwrap(), expected, "popped");
    talk(&addr, "LLEN jobs\r\n", ":0\r\n");
    assert!(console.quit().is_empty(), "nothing more");
}

/// What a server answers on `stream` to one who shows `password` and then
/// asks `command`, until it closes.
fn shown(mut stream: impl Read + Write, password: &str, command: &str) -> String {
    let asked = format!("AUTH {password}\r\n{command}\r\nQUIT\r\n");
    stream.write_all(asked.as_bytes()).unwrap();
    let mut answered = Vec::new();
    // It may close without a word of TLS.
    let _length = stream.read_to_end(&mut answered);
    String::from_utf8(answered).unwrap()
}

//= docs/redis.md#say-who-may-connect
//# A file with a mistake in it changes nothing
#[test]
fn a_node_lets_in_who_gives_a_password_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path();
    let trusts = certified(files);
    let [list, chain, key] = ["list", "cert.pem", "key.pem"].map(|name| files.join(name));
    let writer = told("key DIR --caller", &files.join("me"));
    let made = [
        "shop default write",
        "report default read",
        "new default read",
    ]
    .map(|who| told(&format!("redis-password {who}"), files));
    let [shop, report, new] = made.each_ref().map(|made| made.split_once('\n').unwrap());
    fs::write(&list, [shop.1, report.1].join("\n")).unwrap();
    let node = dir.path().join("node");
    let mut console = Console::start(
        &[
            ["--id", "1"],
            ["--listen", "127.0.0.1:0"],
            ["--redis", "127.0.0.1:0"],
            ["--redis-passwords", list.to_str().unwrap()],
            ["--redis-writer", &writer],
            ["--redis-cert", chain.to_str().unwrap()],
            ["--redis-key", key.to_str().unwrap()],
        ]
        .concat()
        .into_iter()
        .chain(["--found"])
        .collect::<Vec<_>>(),
        &node,
    );
    let addr = serving(&console);
    let asks = |(password, _): (&str, &str), command: &str| {
        shown(encrypted(&addr, &trusts).unwrap(), password, command)
    };
    until(&mut console, "+OK\r\n+OK\r\n+OK\r\n", || {
        asks(shop, "SET k v")
    });
    assert_eq!(asks(report, "GET k"), "+OK\r\n$1\r\nv\r\n+OK\r\n");
    let refused = asks(report, "SET k w");
    assert!(refused.contains("-NOPERM"), "{refused}");
    let unknown = asks(new, "GET k");
    assert!(
        unknown.contains("-WRONGPASS") && unknown.contains("-NOAUTH"),
        "{unknown}"
    );
    // A pass opens it too, and this machine needs no encryption.
    let pass = told("pass DIR default", &files.join("me"));
    let plain = std::net::TcpStream::connect(&addr).unwrap();
    assert_eq!(shown(plain, &pass, "GET k"), "+OK\r\n$1\r\nv\r\n+OK\r\n");

    // What the file says later holds by itself, unless it says nothing.
    fs::write(&list, format!("{}\n{}", report.1, new.1)).unwrap();
    until(&mut console, "$1\r\nv\r\n", || asks(new, "GET k"));
    assert!(asks(shop, "GET k").contains("-WRONGPASS"), "it is gone");
    fs::write(&list, "shop default all").unwrap();
    assert_eq!(asks(report, "GET k"), "+OK\r\n$1\r\nv\r\n+OK\r\n");
    drop(console.quit());
}
