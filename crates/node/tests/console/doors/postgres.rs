//! Clients of `PostgreSQL` served from inside a node.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::client::Resumption;
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use super::apps::Four;
use super::tenants::{free_door, hosting, lodge};
use super::{ANSWER_TIMEOUT, Console, ask_for, key_of, own_addr};

/// How a client begins, and what it asks.
#[derive(Clone, Copy)]
struct Asks<'a> {
    user: &'a str,
    /// What it gives as its password, if anything.
    pass: Option<&'a str>,
    database: &'a str,
    sql: &'a str,
}

impl Asks<'_> {
    /// What it says to the server.
    fn said(self) -> Vec<u8> {
        let (user, database) = (self.user, self.database);
        let start = format!("\0\x03\0\0user\0{user}\0database\0{database}\0\0");
        let mut said = framed(&start);
        for (tag, text) in [(b'p', self.pass), (b'Q', Some(self.sql))] {
            if let Some(text) = text {
                said.push(tag);
                said.extend(framed(&format!("{text}\0")));
            }
        }
        said
    }

    /// What the server on `stream` sends it, up to where it closes the
    /// connection.
    fn over(self, mut stream: impl Read + Write) -> String {
        let mut said = self.said();
        said.push(b'X');
        said.extend(framed(""));
        stream.write_all(&said).unwrap();
        stream.flush().unwrap();
        let mut answer = Vec::new();
        // A client that is turned away said more than is read.
        let _length = stream.read_to_end(&mut answer);
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// The same, of the server at `addr`.
    fn of(self, addr: &str) -> String {
        self.over(connected(addr))
    }
}

/// The body of a message, after its length.
fn framed(body: &str) -> Vec<u8> {
    let length = u32::try_from(body.len().saturating_add(4)).unwrap();
    [&length.to_be_bytes(), body.as_bytes()].concat()
}

fn connected(addr: &str) -> TcpStream {
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    stream
}

/// A node in `dir` that answers the clients of `PostgreSQL` with `options`,
/// and where.
fn answering(dir: &Path, options: &[&str]) -> (Console, String) {
    answering_at("127.0.0.1:0", dir, options)
}

/// The same, where other nodes reach it at `listen`.
fn answering_at(listen: &str, dir: &Path, options: &[&str]) -> (Console, String) {
    let mut args = vec!["--id", "1", "--listen", listen];
    args.extend(["--postgres", "127.0.0.1:0", "--found"]);
    args.extend(options);
    let console = Console::start(&args, dir);
    let addr = served(&console);
    (console, addr)
}

/// Where the node that `console` started answers the clients of `PostgreSQL`.
fn served(console: &Console) -> String {
    let answering = console.read(1);
    answering
        .strip_prefix("answering SQL at postgres://")
        .and_then(|rest| rest.strip_suffix("/default"))
        .unwrap_or_else(|| panic!("answering: {answering:?}"))
        .to_owned()
}

/// Has the client of `asks` ask until it is told `sign`, which it is once the
/// cluster has a leader and names the space.
fn until(console: &mut Console, sign: &str, asks: impl Fn() -> String) {
    let mut answer = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            answer = asks();
            answer.contains(sign)
        }),
        "{answer}"
    );
}

#[test]
fn a_node_answers_the_clients_of_postgresql_itself() {
    let dir = tempfile::tempdir().unwrap();
    // It asks itself what it counted where it was told to listen first.
    let listen = own_addr();
    let start = || answering_at(&listen, dir.path(), &["--postgres-anyone"]);
    let (mut console, addr) = start();
    let asked = |database, sql| anyone(database, sql).of(&addr);
    until(&mut console, "CREATE TABLE\0", || {
        asked("default", "CREATE TABLE pet (name TEXT)")
    });
    let added = asked("default", "INSERT INTO pet VALUES ('Rex')");
    assert!(added.contains("INSERT 0 1\0"), "{added}");
    let found = asked("default", "SELECT name FROM pet");
    assert!(found.contains("Rex"), "{found}");
    let lost = asked("other", "SELECT 1");
    assert!(lost.contains("3D000"), "{lost}");
    let wrong = asked("default", "SELECT nosuch FROM pet");
    assert!(wrong.contains("42703"), "{wrong}");

    // What it was asked is there at once, and after it starts again.
    let counted = |node: &mut Console, lines| {
        let table = node.ask("statements default --by count", lines);
        let line = |statement: &str| {
            let line = table.lines().find(|line| line.ends_with(statement));
            let line = line.unwrap_or_else(|| panic!("{statement}: {table}"));
            let cells = line.split_whitespace().take(3);
            cells.map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(line("INSERT INTO pet VALUES (?)")[..2], ["1", "0"]);
        assert_eq!(line("SELECT name FROM pet"), ["1", "0", "1"]);
        assert_eq!(line("SELECT nosuch FROM pet"), ["1", "1", "0"]);
        assert!(!table.contains("Rex"), "no values: {table}");
    };
    counted(&mut console, 5);
    // One that failed is told by itself, with why.
    let failed = console.ask("logs default @database --text nosuch", 2);
    assert!(
        failed.contains(" sql SELECT nosuch FROM pet failed request "),
        "{failed}"
    );
    assert!(
        failed.contains("    failed 42703 undefined_column"),
        "{failed}"
    );
    // Its values are told only while somebody asks for them.
    assert!(!failed.contains("info "), "{failed}");
    let noted = console.ask("statements default --values 30m", 1);
    assert_eq!(noted.trim_end(), "ok: values are noted for 1800s");
    let revealed = asked("default", "SELECT nosuch FROM pet WHERE name = 'Rex'");
    assert!(revealed.contains("42703"), "{revealed}");
    let operated = console.ask("logs default @database --text operator", 2);
    assert!(
        operated.contains("    info   asked by an operator"),
        "{operated}"
    );
    let told = console.ask("logs default @database --text nosuch", 5);
    assert!(told.contains(" WHERE name = 'Rex'"), "{told}");
    let hidden = console.ask("statements default --values off", 1);
    assert_eq!(hidden.trim_end(), "ok: values are not noted");
    drop(console.quit());
    let (mut again, _) = start();
    assert!(again.rounds_until("beat", |node| {
        node.ask("statements default --most 0", 1) == "ok: the space was asked nothing like that"
    }));
    counted(&mut again, 6);
}

#[test]
fn what_is_notified_at_one_node_is_heard_at_the_others() {
    let dirs = std::array::from_fn(|_| tempfile::tempdir().unwrap());
    let options = ["--postgres", "127.0.0.1:0", "--postgres-anyone"];
    let [mut first, second] = super::redis::cluster(&dirs, &options);
    let [here, there] = [&first, &second].map(served);
    let mut listener = Listener::at(&there, "default");
    // A node spreads to the others once it learned of them.
    let is_heard = first.rounds_until("keep", |_| {
        let _told = anyone("default", "NOTIFY news, 'hi'").of(&here);
        listener.was_told("hi")
    });
    assert!(is_heard, "{:?}", listener.texts());
    for console in [first, second] {
        drop(console.quit());
    }
}

/// A connection to a node that listens on the channel `news` of a space, and
/// all that it was told.
struct Listener {
    addr: String,
    space: &'static str,
    stream: TcpStream,
    told: Vec<u8>,
}

impl Listener {
    const SOON: Duration = Duration::from_millis(200);

    /// One to the node at `addr`, that listens on `space`.
    fn at(addr: &str, space: &'static str) -> Self {
        Self {
            addr: addr.to_owned(),
            space,
            stream: Self::connect(addr, space),
            told: Vec::new(),
        }
    }

    fn connect(addr: &str, space: &str) -> TcpStream {
        let mut stream = connected(addr);
        let listens = anyone(space, "LISTEN news").said();
        stream.write_all(&listens).unwrap();
        stream.set_read_timeout(Some(Self::SOON)).unwrap();
        stream
    }

    /// Whether it was told `text` by now. It comes again if there was no such
    /// database yet.
    fn was_told(&mut self, text: &str) -> bool {
        let mut buffer = [0_u8; 4096];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => self.stream = Self::connect(&self.addr, self.space),
                Ok(length) => {
                    self.told.extend_from_slice(&buffer[..length]);
                    continue;
                }
                Err(_) => {}
            }
            return self.texts().iter().any(|told| told == text);
        }
    }

    /// The texts that it was told on the channel, in order.
    fn texts(&self) -> Vec<String> {
        let told = String::from_utf8_lossy(&self.told);
        let after = told.split("news\0").skip(1);
        after
            .filter_map(|rest| rest.split('\0').next())
            .map(str::to_owned)
            .collect()
    }
}

/// Anyone who asks `sql` of the space `database`.
const fn anyone<'a>(database: &'a str, sql: &'a str) -> Asks<'a> {
    Asks {
        user: "me",
        pass: None,
        database,
        sql,
    }
}

/// A node outside the committee believes enough of its members, and one of
/// them its own replica.
#[test]
fn what_a_transaction_on_a_bft_space_tells_is_heard_at_every_node() {
    let (four, client_dir) = (Four::new(), tempfile::tempdir().unwrap());
    let options = ["--postgres", "127.0.0.1:0", "--postgres-anyone"];
    let lines = "shard 40\nspace 7 ledger\n";
    let more = std::array::from_fn(|_| options.to_vec());
    let mut members = four.start(lines, &key_of(client_dir.path()), more);
    let addrs: Vec<_> = members.iter().map(served).collect();

    let gate_dir = tempfile::tempdir().unwrap();
    let (gate_listen, [charter, ..]) = (own_addr(), four.each("charter"));
    let peers = four.peers();
    let mut args = vec!["--id", "5", "--listen", &gate_listen, "--charter", &charter];
    args.extend(peers.iter().flat_map(|peer| ["--peer", peer.as_str()]));
    args.extend(options);
    let gate = Console::start(&args, gate_dir.path());
    let gate_key = key_of(gate_dir.path());
    let first = members.first_mut().unwrap();
    let add = format!("add 5 {gate_listen} {gate_key}");
    drop(ask_for(first, &add, 1, "ok"));

    until(first, "CREATE TABLE\0", || {
        anyone("ledger", "CREATE TABLE pet (name TEXT)").of(&addrs[0])
    });
    let mut listeners = [
        Listener::at(&addrs[1], "ledger"),
        Listener::at(&served(&gate), "ledger"),
    ];
    // A node spreads to the others once it learned of them.
    let reached = first.rounds_until("keep", |_| {
        let told = anyone("ledger", "NOTIFY news, 'hi'").of(&addrs[0]);
        assert!(told.contains("NOTIFY\0"), "{told}");
        listeners.iter_mut().all(|there| there.was_told("hi"))
    });
    assert!(reached, "{:?}", listeners.each_ref().map(Listener::texts));

    // With the changes of its transaction, or not at all.
    let back = "BEGIN; INSERT INTO pet VALUES ('Tom'); NOTIFY news, 'never'; ROLLBACK";
    let back = anyone("ledger", back).of(&addrs[0]);
    assert!(back.contains("ROLLBACK\0"), "{back}");
    let done = "LISTEN news; BEGIN; INSERT INTO pet VALUES ('Rex'); \
                SELECT pg_notify('news', 'one'); NOTIFY news, 'two'; COMMIT";
    let done = anyone("ledger", done).of(&addrs[2]);
    // It hears of what it said itself before it is told that all is done.
    let (said, _) = done.rsplit_once('Z').unwrap();
    assert!(said.contains("news\0one\0"), "{done}");
    assert!(said.contains("news\0two\0"), "{done}");
    for there in &mut listeners {
        assert!(
            (0..50).any(|_| there.was_told("two")),
            "{:?}",
            there.texts()
        );
        let mut texts = there.texts();
        texts.retain(|text| text != "hi");
        assert_eq!(texts, ["one", "two"], "once, and in order");
    }
    for console in members.into_iter().chain([gate]) {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

#[test]
fn what_a_transaction_tells_stays_in_its_space_on_a_shared_shard() {
    let node = tempfile::tempdir().unwrap();
    let door = free_door();
    let more = ["--postgres", &door, "--postgres-anyone", "--found"];
    let lines = ("steward OWN", "100 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok");
    for name in ["shop", "game"] {
        assert!(lodge(node.path(), &charters, &["open", name]).0, "{name}");
    }
    let mut game = Listener::at(&door, "game");
    let mut shop = Listener::at(&door, "shop");
    let reached = console.rounds_until("errand", |_| {
        let said = ["game", "shop"].map(|space| {
            let sql = format!("NOTIFY news, '{space}'");
            anyone(space, &sql).of(&door)
        });
        assert!(
            said.iter().all(|said| said.contains("NOTIFY\0")),
            "{said:?}"
        );
        game.was_told("game") && shop.was_told("shop")
    });
    assert!(reached, "{:?} {:?}", game.texts(), shop.texts());
    assert!(game.texts().iter().all(|text| text == "game"));
    assert!(shop.texts().iter().all(|text| text == "shop"));
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_says_how_well_the_texts_of_a_table_go_with_words() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = answering(dir.path(), &["--postgres-anyone"]);
    let asked = |sql| anyone("default", sql).of(&addr);
    until(&mut console, "CREATE TABLE\0", || {
        asked("CREATE TABLE pet (name TEXT, says TEXT)")
    });
    let added = asked("INSERT INTO pet VALUES ('Rex', 'woof'), ('Tom', 'meow meow')");
    assert!(added.contains("INSERT 0 2\0"), "{added}");
    // Of texts that are there already, and of those that come later.
    let indexed = asked("CREATE INDEX said ON pet USING bm25 (says)");
    assert!(indexed.contains("CREATE INDEX\0"), "{indexed}");
    let meowing = "SELECT name FROM pet WHERE text_score(says, 'meow') > 0 \
                   ORDER BY text_score(says, 'meow') DESC LIMIT 5";
    until(&mut console, "Tom", || asked(meowing));
    let found = asked(meowing);
    assert!(found.contains("SELECT 1\0"), "{found}");
    let changed = asked("UPDATE pet SET says = 'meow?' WHERE name = 'Rex'");
    assert!(changed.contains("UPDATE 1\0"), "{changed}");
    let both = asked(meowing);
    assert!(both.contains("Rex") && both.contains("Tom"), "{both}");
    let gone = asked("DELETE FROM pet WHERE name = 'Tom'");
    assert!(gone.contains("DELETE 1\0"), "{gone}");
    let left = asked(meowing);
    assert!(left.contains("Rex") && !left.contains("Tom"), "{left}");
    drop(console.quit());
}

/// Writes a new certificate and its key where a node looks for them, and is
/// a client that trusts it alone.
pub(super) fn certified(dir: &Path) -> ClientConfig {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    fs::write(dir.join("key.pem"), signing_key.serialize_pem()).unwrap();
    fs::write(dir.join("cert.pem"), cert.pem()).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"postgresql".to_vec()];
    // Looks at the certificate each time: a client that comes back is not
    // shown one.
    config.resumption = Resumption::disabled();
    config
}

/// The server at `addr`, over TLS, as `config` trusts it, if it does.
pub(super) fn encrypted(addr: &str, config: &ClientConfig) -> Option<impl Read + Write> {
    let name = "localhost".try_into().unwrap();
    let mut tls = ClientConnection::new(Arc::new(config.clone()), name).unwrap();
    let mut stream = connected(addr);
    let _done = tls.complete_io(&mut stream).ok()?;
    Some(StreamOwned::new(tls, stream))
}

/// What `oleaph` shows as `line` tells it to, about the key in `dir`.
fn told(line: &str, dir: &Path) -> String {
    let mut oleaph = Command::new(env!("CARGO_BIN_EXE_oleaph"));
    for word in line.split(' ') {
        let _command = match word {
            "DIR" => oleaph.arg(dir),
            word => oleaph.arg(word),
        };
    }
    let output = oleaph.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn who_sees_some_of_a_table_is_told_of_its_words_as_if_it_had_no_more() {
    // Such an index says by itself which rows are seen.
    let told = ["", " INCLUDE (home)"].map(words_of_some);
    assert_eq!(told[0], told[1]);
}

/// What the words of a table come to for someone who sees some of it, where their
/// index is as `including` says.
fn words_of_some(including: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let writer = dir.path().join("writer");
    fs::create_dir_all(&writer).unwrap();
    let user = told("key DIR --caller", &writer);
    let options = [["--postgres-writer", &user], ["--postgres-open", "default"]];
    let (mut console, addr) = answering(&dir.path().join("node"), options.as_flattened());
    let pass = told("pass DIR default --for 10m", &writer);
    let change = |sql| {
        let asks = Asks {
            user: &user,
            pass: Some(&pass),
            database: "default",
            sql,
        };
        asks.of(&addr)
    };
    until(&mut console, "CREATE TABLE\0", || {
        change("CREATE TABLE pet (name TEXT, says TEXT, home TEXT)")
    });
    let index = format!("CREATE INDEX said ON pet USING bm25 (says){including}");
    for (sql, done) in [
        (index.as_str(), "CREATE INDEX"),
        (
            "INSERT INTO pet VALUES ('Rex', 'woof', 'here'), ('Tom', 'meow', 'here'), \
             ('Kit', 'meow meow', 'there'), ('Sue', 'meow meow meow', 'there')",
            "INSERT 0 4",
        ),
    ] {
        let told = change(sql);
        assert!(told.contains(done), "{told}");
    }
    let reads = |sql| {
        let asks = Asks {
            user: "public",
            pass: None,
            database: "default",
            sql,
        };
        asks.of(&addr)
    };
    let own = "FOR (p:pet) WHERE p.home = 'here'";
    for permit in [
        format!("MATCH ON GRAPH CURRENT_GRAPH NODES pet {own}"),
        "READ ON GRAPH CURRENT_GRAPH NODES pet".to_owned(),
    ] {
        let grant = format!("gql default GRANT {permit} TO PUBLIC");
        drop(ask_for(&mut console, &grant, 1, "ok"));
    }
    let score = "SELECT name, text_score(says, 'meow') AS fit FROM pet \
                 WHERE text_score(says, 'meow') > 0 ORDER BY fit DESC";
    until(&mut console, "Tom", || reads(score));
    // The rest is of the connection.
    let answer = || {
        let told = reads(score);
        let from = told.find("Tom").unwrap_or_default();
        told.get(from..).unwrap_or_default().to_owned()
    };
    let before = answer();
    assert!(before.contains("SELECT 1\0"), "{before}");
    assert!(change(score).contains("SELECT 3\0"), "they are there");
    // Nothing of the answer changes with what is hidden.
    let gone = change("DELETE FROM pet WHERE home = 'there'");
    assert!(gone.contains("DELETE 2\0"), "{gone}");
    assert_eq!(answer(), before, "with what is hidden gone");
    drop(console.quit());
    before
}

#[test]
fn a_node_lets_in_who_shows_a_pass_over_what_its_certificate_encrypts() {
    let dir = tempfile::tempdir().unwrap();
    let (writer, files) = (dir.path().join("writer"), dir.path().join("files"));
    for each in [&writer, &files] {
        fs::create_dir_all(each).unwrap();
    }
    let old = certified(&files);
    let user = told("key DIR --caller", &writer);
    let [chain, key] = ["cert.pem", "key.pem"].map(|name| files.join(name));
    let options = [
        ["--postgres-writer", &user],
        ["--postgres-open", "default"],
        ["--postgres-cert", chain.to_str().unwrap()],
        ["--postgres-key", key.to_str().unwrap()],
    ];
    let (mut console, addr) = answering(&dir.path().join("node"), options.as_flattened());
    let pass = told("pass DIR default --for 10m", &writer);
    let make = Asks {
        user: &user,
        pass: Some(&pass),
        database: "default",
        sql: "CREATE TABLE pet (name TEXT)",
    };
    until(&mut console, "CREATE TABLE\0", || {
        make.over(encrypted(&addr, &old).expect("it is trusted"))
    });
    let elsewhere = told("pass DIR other", &writer);
    let misled = Asks {
        pass: Some(&elsewhere),
        ..make
    };
    let refused = misled.of(&addr);
    assert!(refused.contains("28P01"), "{refused}");
    let reads = Asks {
        user: "public",
        pass: None,
        ..make
    };
    let forbidden = reads.of(&addr);
    assert!(forbidden.contains("42501"), "{forbidden}");

    // Another certificate takes over by itself, and one that is none does not.
    let new = certified(&files);
    until(&mut console, "42501", || {
        encrypted(&addr, &new).map_or_else(String::new, |stream| reads.over(stream))
    });
    assert!(encrypted(&addr, &old).is_none(), "the old one is gone");
    drop(console.quit());
}
