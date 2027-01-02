//! Who is let in, and what they see then.

use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Shards as _;
use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey};
use oleaph_doors::senders::{Act, Senders};
use oleaph_logs::{Limits, Logs, Owner, Place, Query};
use oleaph_passes::Pass;
use oleaph_shard::SpaceId;
use oleaph_statements::Statements;
use oleaph_tls::{Spoken, Tls};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use super::super::Databases as _;
use super::client::{Asks, Client, Server, over, over_known};
use crate::guard::Guard;
use crate::guests::{Guests, Known};

use crate::privacy::Privacy;
use crate::refusal::{Refusal, State};

/// What a client sends to ask for encryption.
const ENCRYPT: u32 = 80_877_103;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [seed; 32])
}

fn who(seed: u8) -> Principal {
    Principal::of(&key(seed).verifying_key())
}

/// A pass of whom `seed` gives the key, to `database`, for an hour.
fn pass(server: &Server, seed: u8, database: &str) -> String {
    let key = key(seed);
    let chain = Chain::direct(key.verifying_key());
    let expiry = server.shards().now().after(Duration::from_secs(3600));
    Pass::sign((chain, &key), database, expiry)
        .and_then(|pass| pass.text())
        .unwrap()
}

/// The first writes, and whoever is there reads the databases that are
/// `open`.
fn guests(open: &[&str]) -> Guests {
    let open = open.iter().map(|name| (*name).to_owned()).collect();
    Guests::Known(Known::new([who(1)].into(), open))
}

fn guard(open: &[&str]) -> Guard {
    Guard::new(guests(open), None)
}

/// What a client is told that connects to a server with `guard` as `user`,
/// with a pass of whom `seed` gives the key to `database`.
async fn shown(server: &'static Server, guard: Guard, user: &str, pass: &str) -> (Client, String) {
    let mut client = Client::before(server, guard, Privacy::Private);
    let asked = client.begin(0, &[("user", user)]).await;
    assert_eq!(asked, "password", "of {user}");
    let told = client.password(pass).await;
    (client, told)
}

/// A client whose principal is that of `seed`, let in where `default` is
/// open.
async fn let_in(server: &'static Server, seed: u8) -> Client {
    let pass = pass(server, seed, "default");
    let user = who(seed).to_string();
    let (client, told) = shown(server, guard(&["default"]), &user, &pass).await;
    assert!(told.starts_with("welcome, "), "{told}");
    client
}

/// One that says of nobody that it is them.
async fn anyone(server: &'static Server) -> Client {
    let mut client = Client::before(server, guard(&["default"]), Privacy::Open);
    let told = client.begin(0, &[("user", "public")]).await;
    assert!(told.starts_with("welcome, "), "{told}");
    client
}

//= docs/postgresql.md#say-who-may-connect
//# Passes are taken over TLS or from the same machine only.
//= docs/protection.md#who-asks-too-often
//# and so is a key, a token or a password that does not hold
#[test]
fn who_shows_nobody_is_told_nothing() {
    over(31, async |server| {
        let first = who(1).to_string();
        let good = pass(server, 1, "default");
        let elsewhere = pass(server, 1, "other");
        for (user, pass, why) in [
            (first.as_str(), "", "none is given"),
            (&first, "secret", "it is no pass"),
            (&first, elsewhere.as_str(), "it is of another database"),
            (&who(2).to_string(), &good, "it is of someone else"),
            ("me", &good, "nobody has such a name"),
        ] {
            let failures = || Senders::here().tally(Act::Failure).all();
            let before = failures();
            let (_, told) = shown(server, guard(&["default"]), user, pass).await;
            assert_eq!(told, "error 28P01, left", "{why}");
            assert!(failures() > before, "it goes on record");
        }
        // Something else than a password.
        let mut client = Client::before(server, guard(&[]), Privacy::Private);
        assert_eq!(client.begin(0, &[("user", &first)]).await, "password");
        let asked = Asks::default().query("SELECT 1");
        assert_eq!(client.told(asked).await, "error 08P01, left");
        let (_, told) = shown(server, guard(&[]), &first, &good).await;
        assert!(told.starts_with("welcome, "), "{told}");
    });
}

#[test]
fn only_a_pass_that_does_not_hold_is_one_that_failed() {
    let of_pass = |state| Refusal::new(state, "").is_of_pass();
    assert!(of_pass(State::BadPassword));
    assert!(!of_pass(State::Unauthorized), "it showed none");
    assert!(!of_pass(State::NoDatabase), "it did hold");
}

//= docs/postgresql.md#say-who-may-connect
//# Passes are taken over TLS or from the same machine only.
//= docs/queries.md#see-each-one-that-is-slow-or-fails
//# A PostgreSQL client that is not let in shows as `login`, with the address it came from.
#[test]
fn who_looks_after_a_database_learns_of_those_who_were_not_let_in() {
    let dir = tempfile::tempdir().unwrap();
    let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
    let statements = Arc::new(Statements::open(dir.path(), &logs).unwrap());
    let known = oleaph_query::Known::counting(statements);
    over_known(47, known, async |server| {
        let first = who(1).to_string();
        let good = pass(server, 1, "default");
        let (other, theirs) = (pass(server, 1, "other"), pass(server, 2, "default"));
        let second = who(2).to_string();
        for (user, password) in [
            (first.as_str(), "secret"),
            (&first, &other),
            ("somebody", &good),
            (&second, &theirs),
        ] {
            let _left = shown(server, guard(&[]), user, password).await;
        }
        let mut open = Client::before(server, guard(&[]), Privacy::Open);
        assert_eq!(
            open.begin(0, &[("user", &first)]).await,
            "error 28000, left"
        );
        // There is no such database, and so nobody to tell.
        let mut lost = Client::before(server, guard(&[]), Privacy::Open);
        let elsewhere = [("user", "public"), ("database", "no")];
        assert_eq!(lost.begin(0, &elsewhere).await, "error 3D000, left");
        let (_, told) = shown(server, guard(&[]), &first, &good).await;
        assert!(told.starts_with("welcome, "), "{told}");
    });
    let here = Owner::database(Place::Space(SpaceId::DEFAULT.get().into()));
    let found = logs.find(&here, &Query::last(99)).unwrap();
    let mut told: Vec<_> = found.entries().iter().map(ToString::to_string).collect();
    told.sort_by_key(|said| said.lines().last().map(str::to_owned));
    let reasons = [
        "28000 invalid_authorization_specification: a pass is taken over TLS alone",
        "28P01 invalid_password: the pass is not signed for this database",
        "28P01 invalid_password: the pass is of someone else",
        "28P01 invalid_password: the password is no pass",
        "3D000 invalid_catalog_name: the database is not open to them",
    ];
    assert_eq!(told.len(), reasons.len(), "{told:?}");
    for (said, why) in told.iter().zip(reasons) {
        assert!(
            said.starts_with("login 192.0.2.1 failed request "),
            "{said}"
        );
        assert!(said.ends_with(&format!("    failed {why}\n")), "{said}");
        assert!(
            !said.contains("secret") && !said.contains("somebody"),
            "{said}"
        );
    }
}

#[test]
fn a_pass_is_asked_for_only_where_nobody_else_reads_it() {
    over(32, async |server| {
        let mut client = Client::before(server, guard(&["default"]), Privacy::Open);
        let told = client.begin(0, &[("user", &who(1).to_string())]).await;
        assert_eq!(told, "error 28000, left");
    });
}

#[test]
fn a_database_that_is_not_open_is_as_one_that_there_is_not() {
    over(33, async |server| {
        for (open, database) in [(&[][..], "default"), (&["default"], "no"), (&["no"], "no")] {
            let mut client = Client::before(server, guard(open), Privacy::Open);
            let settings = [("user", "public"), ("database", database)];
            let told = client.begin(0, &settings).await;
            assert_eq!(told, "error 3D000, left", "{database} of {open:?}");
        }
        let user = who(2).to_string();
        let (_, told) = shown(server, guard(&[]), &user, &pass(server, 2, "default")).await;
        assert_eq!(told, "error 3D000, left", "a pass opens nothing by itself");
    });
}

#[test]
fn a_reader_sees_what_they_were_granted() {
    over(34, async |server| {
        let mut writer = let_in(server, 1).await;
        for sql in [
            "CREATE TABLE person (k INT PRIMARY KEY, name TEXT, ill TEXT)",
            "CREATE TABLE secret (k INT PRIMARY KEY)",
            "INSERT INTO person (k, name, ill) VALUES (1, 'Ada', 'yes')",
            "INSERT INTO secret (k) VALUES (7)",
        ] {
            let told = writer.sql(sql).await;
            assert!(!told.contains("error"), "{sql}: {told}");
        }
        let (all, secret) = ("SELECT k, name, ill FROM person", "SELECT k FROM secret");
        let mut reader = let_in(server, 2).await;
        let whole = "gives [k:23 name:25 ill:25], (1 Ada yes), SELECT 1, idle";
        assert_eq!(reader.sql(all).await, whole, "nobody ever said who may");

        for grant in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES person TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES person {k, name} TO PUBLIC",
            &format!(
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES person {{ill}} TO PRINCIPAL '{}'",
                who(2)
            ),
        ] {
            server.gql(grant).await;
        }
        let mut public = anyone(server).await;
        assert_eq!(reader.sql(all).await, whole);
        assert_eq!(public.sql(all).await, "error 42703, idle");
        let named = "gives [k:23 name:25], (1 Ada), SELECT 1, idle";
        assert_eq!(public.sql("SELECT k, name FROM person").await, named);
        let system = "SELECT relname FROM pg_class WHERE relname IN ('person', 'secret') \
                      ORDER BY relname";
        let columns = "SELECT column_name FROM information_schema.columns \
                       WHERE table_name IN ('person', 'secret') ORDER BY column_name";
        // As where nothing ever had such a label.
        let nothing = "gives [k:25], SELECT 0, idle";
        for client in [&mut reader, &mut public] {
            assert_eq!(client.sql("SELECT k FROM never").await, nothing);
            assert_eq!(client.sql(secret).await, nothing);
            let told = client.sql(system).await;
            assert_eq!(told, "gives [relname:19], (person), SELECT 1, idle");
            // Nor is it told as a statement is prepared, or in a transaction.
            for sql in [secret, "SELECT k FROM never"] {
                let described = Asks::default().parse("", sql, &[]).describe("S").sync();
                let shape = client.told(described).await;
                assert_eq!(shape, "parsed, takes [], gives [k:25], idle", "{sql}");
            }
            let within = ["BEGIN", system, "COMMIT"]
                .map(|sql| format!("{sql};"))
                .concat();
            assert_eq!(
                client.sql(&within).await,
                "BEGIN, gives [relname:19], (person), SELECT 1, COMMIT, idle"
            );
        }
        let two = "gives [column_name:19], (k), (name), SELECT 2, idle";
        assert_eq!(public.sql(columns).await, two);
        let found = writer.sql(secret).await;
        assert_eq!(found, "gives [k:23], (7), SELECT 1, idle");
    });
}

//= docs/postgresql.md#say-who-may-connect
//# What was not granted fails with `42501`.
#[test]
fn a_reader_changes_nothing() {
    over(35, async |server| {
        let mut writer = let_in(server, 1).await;
        let _made = writer.sql("CREATE TABLE t (k INT PRIMARY KEY)").await;
        let mut reader = let_in(server, 2).await;
        for sql in [
            "INSERT INTO t (k) VALUES (1)",
            "CREATE TABLE u (k INT)",
            "DROP TABLE t",
            "DELETE FROM t",
        ] {
            assert_eq!(reader.sql(sql).await, "error 42501, idle", "{sql}");
            let begun = reader.sql("BEGIN READ WRITE").await;
            assert_eq!(begun, "BEGIN, within");
            assert_eq!(reader.sql(sql).await, "error 42501, failed", "{sql}");
            assert_eq!(reader.sql("ROLLBACK").await, "ROLLBACK, idle");
        }
        let none = "gives [k:23], SELECT 0, idle";
        assert_eq!(writer.sql("SELECT k FROM t").await, none);
    });
}

#[test]
fn a_reader_neither_listens_nor_tells_but_may_leave() {
    over(124, async |server| {
        let mut reader = let_in(server, 2).await;
        for sql in ["LISTEN a", "NOTIFY a, 'x'"] {
            assert_eq!(reader.sql(sql).await, "error 42501, idle", "{sql}");
        }
        assert_eq!(reader.sql("UNLISTEN a").await, "UNLISTEN, idle");
        assert_eq!(reader.sql("UNLISTEN *").await, "UNLISTEN, idle");
    });
}

#[test]
fn someone_changes_the_rows_that_are_their_own() {
    over(40, async |server| {
        let mut writer = let_in(server, 1).await;
        let table = "CREATE TABLE note (k INT PRIMARY KEY, owner TEXT, v INT)";
        assert_eq!(writer.sql(table).await, "CREATE TABLE, idle");
        let me = who(2);
        let own = "FOR (n:note) WHERE n.owner = MSG_CALLER()";
        for (what, of) in [
            ("MATCH", ""),
            ("READ", "{k, owner, v}"),
            ("CREATE", "{k, owner, v}"),
            ("UPDATE", "{v}"),
            ("DELETE", ""),
        ] {
            let own = if what == "MATCH" || what == "READ" {
                ""
            } else {
                own
            };
            let on = format!("ON GRAPH CURRENT_GRAPH NODES note {of} {own}");
            server.gql(&format!("GRANT {what} {on} TO PUBLIC")).await;
        }
        let _others = writer.sql("INSERT INTO note VALUES (1, 'you', 1)").await;

        let mut mine = let_in(server, 2).await;
        let row = |k: u8| format!("INSERT INTO note (k, owner, v) VALUES ({k}, '{me}', 0)");
        assert_eq!(mine.sql(&row(2)).await, "INSERT 0 1, idle");
        let (all, one) = ("UPDATE note SET v = 5", "UPDATE note SET v = 5 WHERE k = 2");
        assert_eq!(mine.sql(all).await, "error 42501, idle");
        assert_eq!(mine.sql(one).await, "UPDATE 1, idle");
        assert_eq!(mine.sql(&row(1)).await, "error 23505, idle");
        let declared = mine.sql("CREATE TABLE u (k INT PRIMARY KEY)").await;
        assert_eq!(declared, "error 42501, idle");
        let mut public = anyone(server).await;
        assert_eq!(public.sql(&row(9)).await, "error 42501, idle");

        // Several at once, all or none.
        assert_eq!(mine.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(mine.sql(&row(3)).await, "INSERT 0 1, within");
        let gone = mine.sql("DELETE FROM note WHERE k = 2").await;
        assert_eq!(gone, "DELETE 1, within");
        assert_eq!(mine.sql("COMMIT").await, "COMMIT, idle");
        assert_eq!(mine.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(mine.sql(&row(4)).await, "INSERT 0 1, within");
        let revoked = format!("ON GRAPH CURRENT_GRAPH NODES note {{k, owner, v}} {own}");
        server
            .gql(&format!("REVOKE CREATE {revoked} FROM PUBLIC"))
            .await;
        assert_eq!(mine.sql("COMMIT").await, "error 40001, idle");
        assert_eq!(mine.sql("BEGIN READ ONLY").await, "BEGIN, within");
        let read_only = mine.sql("DELETE FROM note").await;
        assert_eq!(read_only, "error 25006, failed");
        assert_eq!(mine.sql("ROLLBACK").await, "ROLLBACK, idle");
        let left = writer.sql("SELECT k, v FROM note ORDER BY k").await;
        assert_eq!(left, "gives [k:23 v:23], (1 1), (3 0), SELECT 2, idle");
    });
}

#[test]
fn whoever_may_not_write_everything_holds_no_lock_and_copies_what_they_may() {
    over(41, async |server| {
        let mut writer = let_in(server, 1).await;
        let _made = writer.sql("CREATE TABLE t (id SERIAL, v TEXT)").await;
        let _counted = writer.sql("CREATE SEQUENCE s").await;
        for what in ["MATCH", "READ {id, v}"] {
            let (what, of) = what.split_once(' ').unwrap_or((what, ""));
            let on = format!("ON GRAPH CURRENT_GRAPH NODES t {of}");
            server.gql(&format!("GRANT {what} {on} TO PUBLIC")).await;
        }
        let someone = format!("TO PRINCIPAL '{}'", who(2));
        let create = "GRANT CREATE ON GRAPH CURRENT_GRAPH NODES t {id, v}";
        server.gql(&format!("{create} {someone}")).await;

        let copy = || Asks::default().copy("COPY t (v) FROM STDIN", "a\n");
        let mut public = anyone(server).await;
        assert_eq!(public.told(copy()).await, "error 42501, idle");
        assert_eq!(public.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(public.told(copy()).await, "error 42501, failed");
        let _over = public.sql("ROLLBACK").await;
        // One that is seen to only read stays so.
        let begun = public.sql("BEGIN; SELECT 1 AS one").await;
        assert!(begun.ends_with("SELECT 1, within"), "{begun}");
        assert_eq!(public.told(copy()).await, "error 42501, failed");

        let mut mine = let_in(server, 2).await;
        let added = mine.sql("INSERT INTO t (v) VALUES ('a')").await;
        assert_eq!(added, "INSERT 0 1, idle");
        let last = "SELECT lastval() AS l, currval('t_id_seq') AS c";
        let one = "gives [l:20 c:20], (1 1), SELECT 1";
        assert_eq!(mine.sql(last).await, format!("{one}, idle"));
        assert_eq!(mine.sql("SELECT currval('s')").await, "error 42P01, idle");
        assert_eq!(mine.told(copy()).await, "in 0 [0], COPY 1, idle");
        assert_eq!(mine.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(mine.told(copy()).await, "in 0 [0], COPY 1, within");
        assert_eq!(mine.told(copy()).await, "in 0 [0], COPY 1, within");
        assert_eq!(mine.sql("COMMIT").await, "COMMIT, idle");
        for read_only in ["BEGIN READ ONLY", "BEGIN READ ONLY; SELECT 1 AS one"] {
            let told = mine.sql(read_only).await;
            assert!(told.ends_with("within"), "{told}");
            assert_eq!(mine.told(copy()).await, "error 25006, failed");
            assert_eq!(mine.sql("ROLLBACK").await, "ROLLBACK, idle");
        }
        for lock in [
            "SELECT pg_advisory_lock(7)",
            "SELECT pg_try_advisory_lock(7)",
            "SELECT pg_advisory_unlock_all()",
        ] {
            assert_eq!(mine.sql(lock).await, "error 42501, idle", "{lock}");
        }
        let taken = writer.sql("SELECT pg_try_advisory_lock(7) AS l").await;
        assert_eq!(taken, "gives [l:16], (t), SELECT 1, idle");
    });
}

#[test]
fn a_writer_says_who_may_do_what() {
    over(43, async |server| {
        let mut writer = let_in(server, 1).await;
        for (sql, told) in [
            (
                "CREATE TABLE note (k INT PRIMARY KEY, owner TEXT)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO note VALUES (1, 'you'), (2, 'me')",
                "INSERT 0 2, idle",
            ),
            ("GRANT SELECT ON note TO PUBLIC", "GRANT, idle"),
            ("REVOKE SELECT ON note FROM PUBLIC", "REVOKE, idle"),
            ("GRANT SELECT ON never TO PUBLIC", "error 42P01, idle"),
            ("GRANT SELECT ON note TO someone", "error 42704, idle"),
            (
                "GRANT SELECT ON note WHERE owner LIKE 'y%' TO PUBLIC",
                "error 0A000, idle",
            ),
        ] {
            assert_eq!(writer.sql(sql).await, told, "{sql}");
        }
        let mut reader = let_in(server, 2).await;
        let seen = "SELECT k FROM note";
        // As where nothing ever had such a label.
        let none = "gives [k:25], SELECT 0, idle";
        assert_eq!(reader.sql(seen).await, none);
        let grant = "GRANT SELECT ON note WHERE owner = 'you' TO PUBLIC";
        assert_eq!(reader.sql(grant).await, "error 42501, idle");
        // Nothing is told of its shape as it is prepared.
        let described = Asks::default().parse("", grant, &[]).describe("S").sync();
        let shape = writer.told(described).await;
        assert_eq!(shape, "parsed, takes [], gives nothing, idle");

        assert_eq!(writer.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(writer.sql(grant).await, "GRANT, within");
        assert_eq!(reader.sql(seen).await, none);
        assert_eq!(writer.sql("COMMIT").await, "COMMIT, idle");
        let one = "gives [k:23], (1), SELECT 1, idle";
        assert_eq!(reader.sql(seen).await, one);
        let may = "SELECT has_table_privilege('note', 'SELECT') AS s, \
                   has_table_privilege('note', 'DELETE') AS d";
        let rights = reader.sql(may).await;
        assert_eq!(rights, "gives [s:16 d:16], (t f), SELECT 1, idle");
        let policies = "SELECT qual FROM pg_policies";
        let told = writer.sql(policies).await;
        assert_eq!(
            told,
            "gives [qual:25], ((owner = 'you'::text)), SELECT 1, idle"
        );
        assert_eq!(
            reader.sql(policies).await,
            "gives [qual:25], SELECT 0, idle"
        );
    });
}

//= docs/postgresql.md#transactions
//# If permissions change while someone other than a writer has one open, it
//# fails with `40001`.
#[test]
fn a_transaction_tells_of_no_time_when_one_saw_something_else() {
    over(36, async |server| {
        let mut writer = let_in(server, 1).await;
        let _made = writer
            .sql("CREATE TABLE t (k INT PRIMARY KEY, v INT)")
            .await;
        let _put = writer.sql("INSERT INTO t (k, v) VALUES (1, 1)").await;
        let grant = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES t TO PUBLIC";
        let read = "GRANT READ ON GRAPH CURRENT_GRAPH NODES t {k, v} TO PUBLIC";
        server.gql(grant).await;
        server.gql(read).await;
        let mut public = anyone(server).await;
        assert_eq!(public.sql("BEGIN").await, "BEGIN, within");
        let one = "gives [k:23], (1), SELECT 1, within";
        assert_eq!(public.sql("SELECT k FROM t").await, one);
        // All of the transaction is of the moment that it began at.
        let _another = writer.sql("INSERT INTO t (k, v) VALUES (2, 2)").await;
        assert_eq!(public.sql("SELECT k FROM t").await, one);
        server
            .gql("REVOKE READ ON GRAPH CURRENT_GRAPH NODES t {v} FROM PUBLIC")
            .await;
        let told = public.sql("SELECT k FROM t").await;
        assert_eq!(told, "error 40001, failed");
        assert_eq!(public.sql("ROLLBACK").await, "ROLLBACK, idle");
        let both = "gives [k:23], (1), (2), SELECT 2, idle";
        assert_eq!(public.sql("SELECT k FROM t ORDER BY k").await, both);
        // What was hidden at the time is not told later, though it is seen now.
        assert_eq!(
            public.sql("BEGIN; SELECT 1 AS one").await,
            "BEGIN, gives [one:23], (1), SELECT 1, within"
        );
        server.gql(read).await;
        let late = public.sql("SELECT v FROM t").await;
        assert_eq!(late, "error 40001, failed");
    });
}

/// A certificate of this machine that vouches for itself, with its key.
fn certificate() -> CertifiedKey<rcgen::KeyPair> {
    generate_simple_self_signed(["localhost".to_owned()]).unwrap()
}

fn tls(certificate: &CertifiedKey<rcgen::KeyPair>) -> Tls {
    let key = certificate.signing_key.serialize_pem();
    let certificate = certificate.cert.pem();
    let pair = (certificate.as_bytes(), key.as_bytes());
    Tls::new(pair, &[Spoken::Postgres]).unwrap()
}

/// A client that trusts `certificate` alone, and says that it speaks
/// `protocols`.
fn trusting(certificate: &CertifiedKey<rcgen::KeyPair>, protocols: &[&[u8]]) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    roots.add(certificate.cert.der().clone()).unwrap();
    let mut config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = protocols.iter().map(|one| one.to_vec()).collect();
    config
}

//= docs/postgresql.md#say-who-may-connect
//# Passes are taken over TLS or from the same machine only.
#[test]
fn a_pass_is_taken_over_what_is_encrypted() {
    over(37, async |server| {
        let certificate = certificate();
        let tls = tls(&certificate);
        let guard = || Guard::new(guests(&[]), Some(tls.clone()));
        let user = who(1).to_string();
        let pass = pass(server, 1, "default");

        let mut open = Client::before(server, guard(), Privacy::Open);
        open.first(80_877_104, &[]).await;
        assert_eq!(open.byte().await, b'N', "Kerberos is not spoken");
        assert_eq!(open.begin(0, &[("user", &user)]).await, "error 28000, left");

        for asks in [true, false] {
            let mut client = Client::before(server, guard(), Privacy::Open);
            if asks {
                client.first(ENCRYPT, &[]).await;
                assert_eq!(client.byte().await, b'S');
            }
            let spoken: &[&[u8]] = if asks { &[] } else { &[b"postgresql"] };
            let config = trusting(&certificate, spoken);
            let mut client = client.encrypt(config).await.unwrap();
            // What is encrypted is not encrypted again.
            client.first(ENCRYPT, &[]).await;
            assert_eq!(client.byte().await, b'N');
            assert_eq!(client.begin(0, &[("user", &user)]).await, "password");
            let told = client.password(&pass).await;
            assert!(told.starts_with("welcome, "), "{told}");
            let one = "gives [one:23], (1), SELECT 1, idle";
            assert_eq!(client.sql("SELECT 1 AS one").await, one);
        }
        // One that encrypts at once may mean another server.
        let client = Client::before(server, guard(), Privacy::Open);
        let told = match client.encrypt(trusting(&certificate, &[])).await {
            Ok(mut client) => client.until(b'Z').await,
            Err(_) => "left".to_owned(),
        };
        assert_eq!(told, "left");
    });
}

#[test]
fn what_is_said_before_it_is_encrypted_is_not_taken_for_encrypted() {
    over(38, async |server| {
        let guard = Guard::new(guests(&["default"]), Some(tls(&certificate())));
        let mut client = Client::before(server, guard, Privacy::Open);
        // Both arrive at once.
        client.first_two(ENCRYPT, &[("user", "public")]).await;
        assert_eq!(client.until(b'Z').await, "left");
    });
}

//= docs/postgresql.md#say-who-may-connect
//# so a renewed one needs no restart
//= docs/https.md#https
//# so replacing them needs no restart
#[test]
fn a_certificate_is_renewed_as_it_runs() {
    over(39, async |server| {
        let (old, new) = (certificate(), certificate());
        let tls = tls(&old);
        let connects = async |to: &CertifiedKey<rcgen::KeyPair>| {
            let guard = Guard::new(Guests::Anyone, Some(tls.clone()));
            let client = Client::before(server, guard, Privacy::Open);
            let client = client.encrypt(trusting(to, &[b"postgresql"]));
            client.await.is_ok()
        };
        assert!(connects(&old).await && !connects(&new).await);
        let (chain, key) = (new.cert.pem(), new.signing_key.serialize_pem());
        for (one, other) in [
            ("", key.as_str()),
            (&chain, ""),
            (&chain, &old.signing_key.serialize_pem()),
        ] {
            let refused = tls.renew(one.as_bytes(), other.as_bytes());
            assert!(refused.is_err(), "{refused:?}");
        }
        assert!(connects(&old).await, "the old one stays");
        tls.renew(chain.as_bytes(), key.as_bytes()).unwrap();
        assert!(connects(&new).await && !connects(&old).await);
    });
}
