//! A program that keeps its data in the Redis server that the Plot serves.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lenticel_core::{
    CursorAdvance, Draft, Generation, InputPos, PlotError, PlotStore as _, TurnCommit, TurnId,
    TurnOrigin, TurnTrigger,
};
use oleaph_lenticel::OleaphPlot;
use oleaph_passes::Password;
use oleaph_resp::frame::Request;
use oleaph_resp::{Local, Protocol, Reply};
use oleaph_storage::{Deadline, KvOp, Language, Lifetime, Session, group, interpret_with};
use proptest::prelude::*;

use super::{Cluster, OneShard, event};
use oleaph_client::Shards as _;

/// A connection of the program.
struct Client(TcpStream);

impl Client {
    fn new(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Self(stream)
    }

    fn send(&mut self, command: &[&str]) {
        self.0.write_all(&request(command).encode()).unwrap();
    }

    /// The bytes of the next reply.
    fn reply(&mut self) -> Vec<u8> {
        let mut bytes = self.line();
        let (tag, number) = bytes.split_first().unwrap();
        let tag = *tag;
        let count = String::from_utf8_lossy(number).trim().parse::<usize>();
        // Nothing follows what has no count, or -1.
        let Ok(count) = count else { return bytes };
        if tag == b'$' {
            let mut value = vec![0; count];
            self.0.read_exact(&mut value).unwrap();
            bytes.extend(value);
            bytes.extend(self.line());
        } else if tag == b'*' {
            for _ in 0..count {
                bytes.extend(self.reply());
            }
        }
        bytes
    }

    fn line(&mut self) -> Vec<u8> {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            let mut byte = [0];
            self.0.read_exact(&mut byte).unwrap();
            line.extend(byte);
        }
        line
    }

    fn ask(&mut self, command: &str) -> String {
        self.send(&command.split(' ').collect::<Vec<_>>());
        String::from_utf8(self.reply()).unwrap()
    }
}

fn request(command: &[&str]) -> Request {
    Request::new(
        command
            .iter()
            .map(|word| word.as_bytes().to_vec())
            .collect(),
    )
}

/// What the program shows.
const PASSWORD: &[u8] = b"a-password";

/// A daemon whose turns a test begins and ends.
struct Daemon {
    plot: OleaphPlot<OneShard>,
    addr: SocketAddr,
    generation: Generation,
    ended: u16,
}

impl Daemon {
    fn new(cluster: &Cluster) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut plot = cluster
            .plot("bot")
            .with_redis(listener, &Password::from(PASSWORD.to_vec()));
        let generation = plot.claim().unwrap().generation();
        Self {
            plot,
            addr,
            generation,
            ended: 0,
        }
    }

    /// The number of the turn that ends next.
    const fn next(&self) -> u16 {
        self.ended.checked_add(1).unwrap()
    }

    fn client(&self) -> Client {
        let mut client = Client::new(self.addr);
        let unknown = client.ask("PING");
        assert_eq!(unknown, "-NOAUTH Authentication required.\r\n", "before");
        client.send(&["AUTH", "a-password"]);
        assert_eq!(client.reply(), b"+OK\r\n", "after");
        client
    }

    /// The runner died and another took its place.
    fn crash(&mut self) -> Client {
        self.generation = self.plot.claim().unwrap().generation();
        self.client()
    }

    fn open(&mut self) {
        let at = InputPos::new(self.ended.into());
        let trigger = TurnTrigger::Upstream(event(self.next()));
        let _opened = self.plot.open_turn(self.generation, at, trigger).unwrap();
    }

    fn turn(&self) -> (TurnId, CursorAdvance) {
        let from = InputPos::new(self.ended.into());
        let to = InputPos::new(self.next().into());
        let advance = CursorAdvance::try_new(from, to).unwrap();
        (TurnId::from_raw(to.get()).unwrap(), advance)
    }

    fn end(&mut self) -> Result<(), PlotError> {
        let (turn, advance) = self.turn();
        let cursor = event(self.next());
        let origin = TurnOrigin::Upstream(&cursor);
        let draft = Draft::new();
        let commit = TurnCommit::new(self.generation, turn, advance, origin, &draft);
        let sent = (
            super::request().key().clone(),
            super::request().occurrence(),
        );
        let sent = BTreeSet::from([sent]);
        self.plot.commit_turn(&commit.with_consumed(&sent))?;
        self.ended = self.next();
        Ok(())
    }

    /// The program sends a request, or waits for the answer of one that an
    /// earlier run sent.
    fn send(&mut self) {
        let sent = self.plot.record_intent(self.generation, super::request());
        assert!(sent.is_ok(), "{sent:?}");
    }

    fn skip(&mut self) {
        let (turn, advance) = self.turn();
        let cursor = event(self.next());
        let origin = TurnOrigin::Upstream(&cursor);
        self.plot
            .skip_poison_turn(self.generation, turn, advance, origin)
            .unwrap();
        self.ended = self.next();
    }
}

type Keys = BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)>;

/// Runs `command` on `keys` as a script on a shard would.
fn model(cluster: &Cluster, keys: &mut Keys, command: &[&str]) -> Vec<u8> {
    let mut session = Session::new(cluster.shard.now(), keys);
    let reply = oleaph_resp::read(request(command)).map_or_else(Reply::from, |command| {
        Local::new(&mut session).command(command)
    });
    let batch = session.into_batch();
    for write in batch.ops() {
        match write {
            KvOp::Put { key, value, ends } => {
                let _before = keys.insert(
                    key.clone(),
                    (value.clone(), ends.counted_from(Deadline::ZERO)),
                );
            }
            other @ (KvOp::Delete { .. } | _) => {
                let _before = keys.remove(other.key());
            }
        }
    }
    let mut bytes = Vec::new();
    reply.encode(Protocol::Resp2, &mut bytes);
    bytes
}

#[derive(Debug, Clone)]
enum Step {
    Command(String),
    Open,
    End,
    Skip,
    Crash,
    Wait(u64),
}

fn steps() -> impl Strategy<Value = Step> {
    let forms = prop::sample::select(vec![
        "SET K V",
        "SET K V PX N",
        "SET K V NX",
        "GET K",
        "MGET K a",
        "MSET K V a V",
        "GETDEL K",
        "DEL K",
        "INCRBY K N",
        "APPEND K V",
        "TYPE K",
        "EXISTS K",
        "PEXPIRE K N",
        "PTTL K",
        "PERSIST K",
        "HSET K M V",
        "HSET K M V x V",
        "HINCRBY K M N",
        "HDEL K M",
        "HGETALL K",
        "HLEN K",
        "SADD K M x",
        "SREM K M",
        "SMEMBERS K",
        "SCARD K",
        "ZADD K N M",
        "ZINCRBY K N M",
        "ZREM K M",
        "ZRANK K M",
        "ZRANGE K 0 -1 WITHSCORES",
        "ZCARD K",
        "LPUSH K V M",
        "RPUSH K V",
        "LPOP K",
        "RPOP K",
        "LLEN K",
        "LINDEX K 1",
        "LINDEX K -1",
        "LPOP K 2",
        "RPOP K 3",
        "LTRIM K 1 2",
        "LSET K 1 V",
        "LINSERT K BEFORE V x",
        "LREM K 1 V",
        "LRANGE K 1 2",
        "ZRANGE K 1 2",
        "ZREVRANGE K 0 1",
        "ZCOUNT K 2 9",
        "ZPOPMIN K",
        "LRANGE K 0 -1",
    ]);
    let command = (forms, "[a-d]", "[m-p]", "[0-9]|v", 1..20_u8).prop_map(
        |(form, key, member, value, number)| {
            let words = form.split(' ').map(|word| match word {
                "K" => key.clone(),
                "M" => member.clone(),
                "V" => value.clone(),
                "N" => number.to_string(),
                fixed => fixed.to_owned(),
            });
            Step::Command(words.collect::<Vec<_>>().join(" "))
        },
    );
    prop_oneof![
        20 => command,
        3 => Just(Step::Open),
        3 => Just(Step::End),
        1 => Just(Step::Skip),
        1 => Just(Step::Crash),
        1 => (1..10_u64).prop_map(Step::Wait),
    ]
}

#[test]
fn a_set_that_ended_leaves_no_member_to_the_next_one() {
    // The turn begins before each command: the end of the lifetime passes in
    // it, however much of the set it wrote.
    for begin in 0..3 {
        let cluster = Cluster::new();
        let mut daemon = Daemon::new(&cluster);
        let mut client = daemon.client();
        for (at, command) in ["ZADD a 2 m", "PEXPIRE a 1", "SET b 0"].iter().enumerate() {
            if at == begin {
                daemon.open();
            }
            let _reply = client.ask(command);
        }
        let _before = cluster.shard.now.fetch_add(1, Ordering::Relaxed);
        daemon.end().unwrap();
        assert_eq!(client.ask("ZADD a 3 m"), ":1\r\n", "a new set, {begin}");
        assert_eq!(client.ask("ZRANGE a 1 2"), "*0\r\n", "one member, {begin}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every reply is the one of a server that takes back what an unfinished
    /// turn wrote.
    #[test]
    fn answers_like_a_server_that_undoes_unfinished_turns(
        steps in prop::collection::vec(steps(), 1..80),
    ) {
        let cluster = Cluster::new();
        let mut daemon = Daemon::new(&cluster);
        let mut client = daemon.client();
        let mut keys = Keys::new();
        // The keys as the open turn found them.
        let mut before: Option<Keys> = None;
        for step in steps {
            match step {
                Step::Command(command) => {
                    let words: Vec<_> = command.split(' ').collect();
                    client.send(&words);
                    let expected = model(&cluster, &mut keys, &words);
                    let (reply, expected) = (client.reply(), expected);
                    prop_assert_eq!(
                        String::from_utf8_lossy(&reply),
                        String::from_utf8_lossy(&expected),
                        "{}", command
                    );
                }
                Step::Open if before.is_none() => {
                    daemon.open();
                    before = Some(keys.clone());
                }
                Step::End if before.is_some() => {
                    daemon.end().unwrap();
                    before = None;
                }
                Step::Skip => if let Some(then) = before.take() {
                    daemon.skip();
                    keys = then;
                },
                Step::Crash => {
                    client = daemon.crash();
                    if let Some(then) = before.take() {
                        daemon.open();
                        daemon.skip();
                        keys = then;
                    }
                }
                Step::Wait(millis) => {
                    let _before = cluster.shard.now.fetch_add(millis, Ordering::Relaxed);
                }
                Step::Open | Step::End => {}
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    //= docs/daemons.md#the-program-s-own-data
    //# What it writes while it handles one message is stored once, when it is
    //# done, so a counter does not count twice after a crash.
    /// A turn that runs again gets the replies its first run got before it
    /// sent a request, however long that is ago.
    #[test]
    fn a_turn_that_runs_again_gets_the_same_replies(
        before in prop::collection::vec(steps(), 1..30),
        turn in prop::collection::vec(steps(), 1..30),
        away in 0..30_u64,
    ) {
        let cluster = Cluster::new();
        let mut daemon = Daemon::new(&cluster);
        let wait = |millis| {
            let _before = cluster.shard.now.fetch_add(millis, Ordering::Relaxed);
        };
        let run = |client: &mut Client, steps: &[Step]| {
            let mut replies = Vec::new();
            for step in steps {
                match step {
                    Step::Command(command) => replies.push(client.ask(command)),
                    Step::Wait(millis) => wait(*millis),
                    Step::Open | Step::End | Step::Skip | Step::Crash => {}
                }
            }
            replies
        };
        let mut client = daemon.client();
        let _replies = run(&mut client, &before);
        daemon.open();
        let first = run(&mut client, &turn);
        daemon.send();
        for _ in 0..2 {
            wait(away);
            client = daemon.crash();
            daemon.open();
            let again = run(&mut client, &turn);
            prop_assert_eq!(&again, &first);
        }
    }
}

//= docs/daemons.md#the-program-s-own-data
//# What it writes while it handles one message is stored once, when it is
//# done, so a counter does not count twice after a crash.
#[test]
fn a_turn_reaches_the_shard_as_it_ends() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    let kept = |key: &[u8]| {
        let state = &cluster.shard.state.lock().0;
        let latest = state.latest_by(cluster.shard.now());
        latest.get(key).unwrap().map(std::borrow::Cow::into_owned)
    };
    let total = group::key(b"{bot}:kv:total", b"s");
    assert_eq!(client.ask("SET total 1"), "+OK\r\n");
    assert_eq!(kept(&total).as_deref(), Some(&b"1"[..]), "between turns");
    daemon.open();
    assert_eq!(client.ask("INCR total"), ":2\r\n");
    assert_eq!(kept(&total).as_deref(), Some(&b"1"[..]), "during a turn");
    daemon.end().unwrap();
    assert_eq!(kept(&total).as_deref(), Some(&b"2"[..]), "after it");
    assert_eq!(client.ask("SELECT 3"), "+OK\r\n");
    assert_eq!(client.ask("GET total"), "$-1\r\n", "another database");
    assert_eq!(client.ask("SET total 7"), "+OK\r\n");
    let third = group::key(b"{bot}:kv3:total", b"s");
    assert_eq!(kept(&third).as_deref(), Some(&b"7"[..]), "of its own");
}

#[test]
fn an_older_owner_can_store_nothing() {
    let cluster = Cluster::new();
    let mut old = Daemon::new(&cluster);
    let mut client = old.client();
    old.open();
    assert_eq!(client.ask("SET k old"), "+OK\r\n", "only in the runner");
    let new = Daemon::new(&cluster);
    let lost = old.end();
    assert!(
        matches!(lost, Err(PlotError::StaleGeneration { .. })),
        "{lost:?}"
    );
    let newest = Daemon::new(&cluster);
    let mut fresh = newest.client();
    assert_eq!(fresh.ask("GET k"), "$-1\r\n");
    // Between turns, too.
    let refused = new.client().ask("SET k old");
    assert!(refused.starts_with('-'), "{refused}");
    assert_eq!(fresh.ask("GET k"), "$-1\r\n");
}

#[test]
fn a_write_whose_answer_is_lost_stops_the_program() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    cluster.shard.lose_next_answer();
    let lost = client.ask("INCR k");
    assert!(lost.starts_with('-'), "{lost}");
    let after = client.ask("GET k");
    assert!(after.starts_with('-'), "{after}");
    let check = daemon.plot.verify_generation(daemon.generation);
    assert!(matches!(check, Err(PlotError::Backend(_))), "{check:?}");
    assert_eq!(daemon.crash().ask("GET k"), "$1\r\n1\r\n", "it had applied");
}

#[test]
fn the_program_is_cut_off_when_a_claim_fails() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    assert_eq!(client.ask("PING"), "+PONG\r\n");
    cluster.shard.lose_every_answer();
    let claimed = daemon.plot.claim();
    assert!(matches!(claimed, Err(PlotError::Backend(_))), "{claimed:?}");
    let end = client.0.read(&mut [0]).map_err(|error| error.kind());
    assert!(
        matches!(end, Ok(0) | Err(ErrorKind::ConnectionReset)),
        "{end:?}"
    );
}

#[test]
fn a_transaction_sees_what_was_written_since_it_watched() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let (mut one, mut other) = (daemon.client(), daemon.client());
    daemon.open();
    let mut transact = |meanwhile: &str| {
        assert_eq!(one.ask("WATCH k"), "+OK\r\n");
        let _reply = other.ask(meanwhile);
        assert_eq!(one.ask("MULTI"), "+OK\r\n");
        assert_eq!(one.ask("SET k mine"), "+QUEUED\r\n");
        one.ask("EXEC")
    };
    assert_eq!(transact("SET k theirs"), "*-1\r\n", "written");
    assert_eq!(transact("SET other theirs"), "*1\r\n+OK\r\n", "untouched");
}

#[test]
fn a_client_waits_for_a_value_that_another_pushes() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let (mut waiting, mut pushing) = (daemon.client(), daemon.client());
    daemon.open();
    waiting.send(&["BLPOP", "jobs", "0"]);
    assert_eq!(pushing.ask("PING"), "+PONG\r\n", "others go on");
    assert_eq!(pushing.ask("RPUSH jobs a"), ":1\r\n");
    assert_eq!(waiting.reply(), b"*2\r\n$4\r\njobs\r\n$1\r\na\r\n");
}

#[test]
fn every_key_is_listed_once() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    let _elsewhere = cluster.plot("bot2").claim().unwrap();
    for number in 0..20 {
        assert_eq!(client.ask(&format!("SET key{number} v")), "+OK\r\n");
    }
    daemon.open();
    assert_eq!(client.ask("DEL key3"), ":1\r\n");
    assert_eq!(client.ask("HSET drafted f v"), ":1\r\n");
    let mut names: Vec<_> = (0..20)
        .filter(|number| *number != 3)
        .map(|number| format!("key{number}"))
        .collect();
    names.push("drafted".to_owned());
    names.sort_unstable();

    let listed = |reply: &str| {
        let words = reply.lines().filter(|line| !line.starts_with(['$', '*']));
        words.map(str::to_owned).collect::<Vec<_>>()
    };
    let mut keys = listed(&client.ask("KEYS *"));
    keys.sort_unstable();
    assert_eq!(keys, names);

    let mut scanned = Vec::new();
    let mut cursor = "0".to_owned();
    loop {
        let page = listed(&client.ask(&format!("SCAN {cursor}")));
        let (next, found) = page.split_first().unwrap();
        scanned.extend(found.iter().cloned());
        cursor.clone_from(next);
        if cursor == "0" {
            break;
        }
    }
    scanned.sort_unstable();
    assert_eq!(scanned, names);
}

#[test]
fn a_turn_that_runs_again_finds_what_expired_since() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    assert_eq!(client.ask("SET cooldown 1 PX 3000"), "+OK\r\n");
    let wait = |millis| {
        let _before = cluster.shard.now.fetch_add(millis, Ordering::Relaxed);
    };
    daemon.open();
    wait(100);
    assert_eq!(client.ask("GET cooldown"), "$1\r\n1\r\n");
    assert_eq!(client.ask("SET next 1 PX 5000"), "+OK\r\n");
    daemon.send();
    wait(6000);
    client = daemon.crash();
    assert_eq!(client.ask("GET cooldown"), "$-1\r\n", "no turn is open");
    daemon.open();
    wait(100);
    assert_eq!(client.ask("PTTL cooldown"), ":2900\r\n");
    assert_eq!(client.ask("KEYS *"), "*1\r\n$8\r\ncooldown\r\n");
    assert_eq!(client.ask("SET next 1 PX 5000"), "+OK\r\n");
    wait(2900);
    assert_eq!(client.ask("GET cooldown"), "$-1\r\n", "time goes on");
    assert_eq!(client.ask("KEYS *"), "*1\r\n$4\r\nnext\r\n");
    daemon.send();
    daemon.end().unwrap();
    assert_eq!(client.ask("GET next"), "$-1\r\n", "since the first run");
    daemon.open();
    assert_eq!(client.ask("GET cooldown"), "$-1\r\n", "another turn");
}

#[test]
fn keys_of_one_command_are_read_together() {
    let cluster = Cluster::new();
    let daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    assert_eq!(client.ask("MSET a 1 b 2 c 3"), "+OK\r\n");
    let before = cluster.shard.asked.load(Ordering::Relaxed);
    let read = client.ask("MGET a b c");
    assert_eq!(read, "*3\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n");
    let after = cluster.shard.asked.load(Ordering::Relaxed);
    assert_eq!(after.checked_sub(before), Some(1), "calls");
}

/// How many calls each command makes on a list and a sorted set of 1,000
/// members, whether a turn is open or not.
#[test]
fn a_command_reads_no_more_than_it_needs() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    let numbers: Vec<_> = (0..1000).map(|number| number.to_string()).collect();
    let mut push = vec!["RPUSH", "list"];
    push.extend(numbers.iter().map(String::as_str));
    let mut add = vec!["ZADD", "board"];
    for number in &numbers {
        add.extend([number.as_str(), number.as_str()]);
    }
    for command in [push, add] {
        client.send(&command);
        assert_eq!(client.reply(), b":1000\r\n");
    }
    let one = |value: &str| format!("${}\r\n{value}\r\n", value.len());
    let mut asked = |command: &str| {
        let before = cluster.shard.asked.load(Ordering::Relaxed);
        let reply = client.ask(command);
        let after = cluster.shard.asked.load(Ordering::Relaxed);
        (reply, after.checked_sub(before).unwrap())
    };
    daemon.open();
    for (command, reply, most) in [
        ("LPOP list", one("0"), 2),
        ("RPOP list", one("999"), 2),
        ("LINDEX list 500", one("501"), 3),
        ("LRANGE list -1 -1", format!("*1\r\n{}", one("998")), 2),
        ("LTRIM list 0 989", "+OK\r\n".to_owned(), 3),
        ("LLEN list", ":990\r\n".to_owned(), 1),
        ("LPUSH list a b c d e f", ":996\r\n".to_owned(), 8),
        (
            "LPOP list 4",
            format!("*4\r\n{}{}{}{}", one("f"), one("e"), one("d"), one("c")),
            3,
        ),
        ("LPOP list 2", format!("*2\r\n{}{}", one("b"), one("a")), 3),
        ("ZRANK board 700", ":700\r\n".to_owned(), 2),
        ("ZRANGE board 10 10", format!("*1\r\n{}", one("10")), 3),
        ("ZCOUNT board 100 199", ":100\r\n".to_owned(), 2),
    ] {
        let (found, calls) = asked(command);
        assert_eq!(found, reply, "{command}");
        assert!(calls <= most, "{command}: {calls} calls");
    }
    daemon.end().unwrap();
    assert_eq!(client.ask("LINDEX list -1"), one("990"));
}

/// Pushes the numbers from 0 to before `end` to the list `name`.
fn push(client: &mut Client, name: &str, end: u32) {
    let numbers: Vec<_> = (0..end).map(|number| number.to_string()).collect();
    let mut command = vec!["RPUSH", name];
    command.extend(numbers.iter().map(String::as_str));
    client.send(&command);
    assert_eq!(client.reply(), format!(":{end}\r\n").as_bytes(), "{name}");
}

/// The keys the shard told of, by their places, while `client` got the reply
/// to `command`.
fn told(cluster: &Cluster, client: &mut Client, command: &str) -> (String, u64) {
    let before = cluster.shard.told.load(Ordering::Relaxed);
    let reply = client.ask(command);
    let after = cluster.shard.told.load(Ordering::Relaxed);
    (reply, after.checked_sub(before).unwrap())
}

#[test]
fn a_list_that_ends_soon_is_kept_whole_for_the_next_run() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    for (name, seconds) in [("soon", 60), ("late", 7_200)] {
        push(&mut client, name, 2_500);
        assert_eq!(client.ask(&format!("EXPIRE {name} {seconds}")), ":1\r\n");
    }
    let middle = "$4\r\n1200\r\n";
    let mut index = |name: &str| {
        let (reply, keys) = told(&cluster, &mut client, &format!("LINDEX {name} 1200"));
        assert_eq!(reply, middle, "{name}");
        keys
    };
    assert!(index("soon") < 10, "no turn runs again");
    daemon.open();
    assert!(index("late") < 10, "it is there when the turn runs again");
    let keys = index("soon");
    assert!((2_500..2_510).contains(&keys), "all of them once: {keys}");
    daemon.send();

    let _before = cluster.shard.now.fetch_add(61_000, Ordering::Relaxed);
    client = daemon.crash();
    assert_eq!(client.ask("LLEN soon"), ":0\r\n", "no turn is open");
    daemon.open();
    assert_eq!(client.ask("LINDEX soon 1200"), middle);
    assert_eq!(client.ask("LINDEX soon -1"), "$4\r\n2499\r\n");
    assert_eq!(client.ask("LLEN soon"), ":2500\r\n");
}

#[test]
fn many_unsent_writes_are_counted_by_the_daemon() {
    for (writes, whole) in [(1_024, false), (1_025, true)] {
        let cluster = Cluster::new();
        let mut daemon = Daemon::new(&cluster);
        let mut client = daemon.client();
        push(&mut client, "list", 1_100);
        daemon.open();
        let more = vec!["x"; writes];
        client.send(&[&["RPUSH", "list"], more.as_slice()].concat());
        let _length = client.reply();
        let (reply, keys) = told(&cluster, &mut client, "LINDEX list 700");
        assert_eq!(reply, "$3\r\n700\r\n");
        assert_eq!(keys >= 1_100, whole, "{writes} writes: {keys}");
    }
}

#[test]
fn a_long_list_is_read_a_page_at_a_time() {
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    push(&mut client, "list", 2_500);
    daemon.open();
    let values = |numbers: std::ops::Range<u32>| {
        let head = format!("*{}\r\n", numbers.len());
        numbers.fold(head, |reply, number| {
            let number = number.to_string();
            format!("{reply}${}\r\n{number}\r\n", number.len())
        })
    };
    for (last, numbers, count) in [("-1", 100..2_500, 2_400), ("2147", 100..2_148, 2_048)] {
        let (reply, keys) = told(&cluster, &mut client, &format!("LRANGE list 100 {last}"));
        assert_eq!(reply, values(numbers), "to {last}");
        assert!((count..count + 10).contains(&keys), "each once: {keys}");
    }
}

#[test]
fn a_turn_that_runs_again_is_told_the_time_of_its_first_run() {
    let cluster = Cluster::new();
    cluster.shard.now.store(5_000, Ordering::Relaxed);
    let mut daemon = Daemon::new(&cluster);
    let first = "*2\r\n$1\r\n5\r\n$1\r\n0\r\n";
    assert_eq!(daemon.client().ask("TIME"), first);
    daemon.open();
    cluster.shard.now.store(9_000, Ordering::Relaxed);
    let mut client = daemon.crash();
    assert_eq!(client.ask("TIME"), "*2\r\n$1\r\n9\r\n$1\r\n0\r\n");
    daemon.open();
    assert_eq!(client.ask("TIME"), first);
}

#[test]
fn scripts_and_functions_run_on_the_data() {
    let lua = Arc::new(oleaph_lua::Lua51::default());
    let _already = interpret_with(Language::Lua, lua);
    let cluster = Cluster::new();
    let mut daemon = Daemon::new(&cluster);
    let mut client = daemon.client();
    daemon.open();
    let mut ask = |command: &[&str]| {
        client.send(command);
        String::from_utf8(client.reply()).unwrap()
    };
    let add = "return redis.call('INCRBY', KEYS[1], ARGV[1])";
    assert_eq!(ask(&["EVAL", add, "1", "total", "7"]), ":7\r\n");
    let library = "#!lua name=lib\nredis.register_function('add', \
         function(keys, args) return redis.call('INCRBY', keys[1], args[1]) end)";
    assert_eq!(ask(&["FUNCTION", "LOAD", library]), "$3\r\nlib\r\n");
    let again = ask(&["FUNCTION", "LOAD", library]);
    assert!(again.starts_with('-'), "it is there already: {again}");
    assert_eq!(ask(&["FCALL", "add", "1", "total", "2"]), ":9\r\n");
    assert_eq!(ask(&["GET", "total"]), "$1\r\n9\r\n");
    daemon.end().unwrap();
    assert_eq!(daemon.crash().ask("GET total"), "$1\r\n9\r\n", "stored");
}
