//! Clients of `PostgreSQL` served from inside a node.

use std::io::{Read as _, Write as _};

use super::{ANSWER_TIMEOUT, Console};

/// What the server at `addr` sends one who begins and asks `sql`, up to
/// where it closes the connection.
fn asked(addr: &str, database: &str, sql: &str) -> String {
    let framed = |body: &[u8]| {
        let length = u32::try_from(body.len().saturating_add(4)).unwrap();
        [&length.to_be_bytes(), body].concat()
    };
    let start = format!("\0\x03\0\0user\0me\0database\0{database}\0\0");
    let query = format!("{sql}\0");
    let said = [
        &framed(start.as_bytes())[..],
        b"Q",
        &framed(query.as_bytes()),
        b"X",
        &framed(&[]),
    ];
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    stream.write_all(&said.concat()).unwrap();
    let mut answer = Vec::new();
    let _length = stream.read_to_end(&mut answer).unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn a_node_answers_the_clients_of_postgresql_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
    args.extend(["--postgres", "127.0.0.1:0", "--found"]);
    let mut console = Console::start(&args, dir.path());
    let answering = console.read(1);
    let addr = answering
        .strip_prefix("answering SQL at postgres://")
        .and_then(|rest| rest.strip_suffix("/default"))
        .unwrap_or_else(|| panic!("answering: {answering:?}"))
        .to_owned();
    // It answers once the cluster has a leader and names the namespace.
    let mut answer = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            answer = asked(&addr, "default", "CREATE TABLE pet (name TEXT)");
            answer.contains("CREATE TABLE\0")
        }),
        "{answer}"
    );
    let added = asked(&addr, "default", "INSERT INTO pet VALUES ('Rex')");
    assert!(added.contains("INSERT 0 1\0"), "{added}");
    let found = asked(&addr, "default", "SELECT name FROM pet");
    assert!(found.contains("Rex"), "{found}");
    let lost = asked(&addr, "other", "SELECT 1");
    assert!(lost.contains("3D000"), "{lost}");
    drop(console.quit());
}
