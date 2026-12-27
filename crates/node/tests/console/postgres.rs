//! Statements a node is asked: in SQL by clients of `PostgreSQL`, and in GQL
//! from its console.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::client::Resumption;
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use super::{ANSWER_TIMEOUT, Console, ask_for};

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
    /// What the server on `stream` sends it, up to where it closes the
    /// connection.
    fn over(self, mut stream: impl Read + Write) -> String {
        let framed = |body: &str| {
            let length = u32::try_from(body.len().saturating_add(4)).unwrap();
            [&length.to_be_bytes(), body.as_bytes()].concat()
        };
        let (user, database) = (self.user, self.database);
        let start = format!("\0\x03\0\0user\0{user}\0database\0{database}\0\0");
        let mut said = framed(&start);
        for (tag, text) in [(b'p', self.pass), (b'Q', Some(self.sql))] {
            if let Some(text) = text {
                said.push(tag);
                said.extend(framed(&format!("{text}\0")));
            }
        }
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

fn connected(addr: &str) -> TcpStream {
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    stream
}

/// A node in `dir` that answers the clients of `PostgreSQL` with `options`,
/// and where.
fn answering(dir: &Path, options: &[&str]) -> (Console, String) {
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
    args.extend(["--postgres", "127.0.0.1:0", "--found"]);
    args.extend(options);
    let console = Console::start(&args, dir);
    let answering = console.read(1);
    let addr = answering
        .strip_prefix("answering SQL at postgres://")
        .and_then(|rest| rest.strip_suffix("/default"))
        .unwrap_or_else(|| panic!("answering: {answering:?}"))
        .to_owned();
    (console, addr)
}

/// Has the client of `asks` ask until it is told `sign`, which it is once the
/// cluster has a leader and names the namespace.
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
    let (mut console, addr) = answering(dir.path(), &["--postgres-anyone"]);
    let asked = |database, sql| {
        let (user, pass) = ("me", None);
        Asks {
            user,
            pass,
            database,
            sql,
        }
        .of(&addr)
    };
    until(&mut console, "CREATE TABLE\0", || {
        asked("default", "CREATE TABLE pet (name TEXT)")
    });
    let added = asked("default", "INSERT INTO pet VALUES ('Rex')");
    assert!(added.contains("INSERT 0 1\0"), "{added}");
    let found = asked("default", "SELECT name FROM pet");
    assert!(found.contains("Rex"), "{found}");
    let lost = asked("other", "SELECT 1");
    assert!(lost.contains("3D000"), "{lost}");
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

#[test]
fn an_operator_asks_gql_and_makes_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_for(&mut console, "namespace notes cft", 1, "ok"));
    for _again in 0..2 {
        drop(ask_for(
            &mut console,
            "gql notes CREATE INDEX names IF NOT EXISTS FOR (n:Name) ON (n.at)",
            1,
            "ok",
        ));
    }
    drop(ask_for(
        &mut console,
        "gql notes INSERT (:Name {at: 'moss  green'})",
        1,
        "ok",
    ));
    assert_eq!(
        console.ask("gql notes MATCH (n:Name) RETURN n.at AS at", 1),
        r#"ok: {"columns":["at"],"rows":[["moss  green"]]}"#,
        "as it was typed"
    );
    drop(ask_for(&mut console, "gql notes MATCH (n", 1, "error"));
    assert_eq!(
        console.ask("gql diary MATCH (n) RETURN n", 1),
        "error: there is no namespace diary"
    );
}
