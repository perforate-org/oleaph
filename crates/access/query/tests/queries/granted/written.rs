//! What someone changes who was granted to change something.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{join, join_all, select};
use oleaph_client::Error::Contended;
use oleaph_client::Shards;
use oleaph_crypto::Principal;
use oleaph_gql::{Memory, Whose};
use oleaph_query::{Answer, Broken, Denial, Fault, Known, Queries, Text, Unanswered, Unfit, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::Delivery;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};

/// What lets everyone see all notes, and write what is their own.
const NOTES: [&str; 5] = [
    "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Note TO PUBLIC",
    "GRANT READ ON GRAPH CURRENT_GRAPH NODES Note {text, owner} TO PUBLIC",
    "GRANT CREATE ON GRAPH CURRENT_GRAPH NODES Note {text, owner} FOR (n:Note) \
     WHERE n.owner = MSG_CALLER() TO PUBLIC",
    "GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES Note {text} FOR (n:Note) \
     WHERE n.owner = MSG_CALLER() TO PUBLIC",
    "GRANT DELETE ON GRAPH CURRENT_GRAPH NODES Note FOR (n:Note) \
     WHERE n.owner = MSG_CALLER() TO PUBLIC",
];

pub(crate) fn someone(byte: u8) -> Principal {
    Principal::from_bytes(&[byte]).unwrap()
}

pub(crate) async fn ask<S: Shards>(
    queries: &Queries<'_, S>,
    text: &str,
) -> Result<Answer, Unanswered> {
    queries.ask(HERE, Text::gql(text), &BTreeMap::new()).await
}

/// Lets everyone write their own notes on `cluster`.
pub(crate) async fn grant(cluster: &Cluster) {
    let trusted = Queries::new(cluster);
    for text in NOTES {
        let _granted = ask(&trusted, text).await.unwrap();
    }
}

/// All notes, by their text.
pub(crate) async fn notes(cluster: &Cluster) -> Vec<String> {
    let trusted = Queries::new(cluster);
    let all = "MATCH (n:Note) RETURN n.text AS text ORDER BY text";
    let all = ask(&trusted, all).await.unwrap();
    let text = |row: &Vec<Value>| {
        let Value::Text(text) = &row[0] else {
            panic!("a text: {row:?}");
        };
        text.clone()
    };
    all.rows().iter().map(text).collect()
}

const fn is_forbidden(answer: &Result<Answer, Unanswered>) -> bool {
    matches!(
        answer,
        Err(Unanswered::Broken(Broken::Fault(Fault::Forbidden(_))))
    )
}

#[test]
fn everyone_changes_what_is_their_own() {
    SimRuntime::with_seed(161).block_on(async {
        let cluster = cluster(161).await;
        grant(&cluster).await;
        let trusted = Queries::new(&cluster);
        let [ada, bob] = [1, 2].map(someone);
        for (who, text) in [(ada, "a"), (bob, "b")] {
            let made = format!("INSERT (:Note {{text: '{text}', owner: '{who}'}})");
            let _made = ask(&trusted.by(Some(who)), &made).await.unwrap();
            let refused = ask(&trusted.by(None), &made).await;
            assert!(is_forbidden(&refused), "{refused:?}");
        }
        assert_eq!(notes(&cluster).await, ["a", "b"]);

        let mine = trusted.by(Some(ada));
        for text in [
            "MATCH (n:Note {text: 'b'}) SET n.text = 'taken'",
            "MATCH (n:Note {text: 'b'}) DELETE n",
            // The one of them that is not theirs spoils it for the other.
            "MATCH (n:Note) SET n.text = n.text || '!'",
            "MATCH (n:Note {text: 'a'}) SET n.owner = 'someone'",
        ] {
            let refused = ask(&mine, text).await;
            assert!(is_forbidden(&refused), "{text}: {refused:?}");
        }
        assert_eq!(notes(&cluster).await, ["a", "b"], "nothing is changed");
        let changed = "MATCH (n:Note {text: 'a'}) SET n.text = 'new' RETURN n.text AS text";
        let told = ask(&mine, changed).await.unwrap();
        assert_eq!(told.rows(), [[Value::Text("new".to_owned())]]);
        assert_eq!(notes(&cluster).await, ["b", "new"]);

        let table = "UPDATE note SET text = 'by sql' WHERE owner = $1";
        let given = BTreeMap::from([("1".to_owned(), Value::Text(bob.to_string()))]);
        let theirs = trusted.by(Some(bob));
        let _changed = theirs.ask(HERE, Text::sql(table), &given).await.unwrap();
        let _gone = ask(&mine, "MATCH (n:Note {text: 'new'}) DELETE n")
            .await
            .unwrap();
        assert_eq!(notes(&cluster).await, ["by sql"]);
    });
}

#[test]
fn a_map_writes_no_more_than_what_is_granted() {
    SimRuntime::with_seed(163).block_on(async {
        let cluster = cluster(163).await;
        grant(&cluster).await;
        let trusted = Queries::new(&cluster);
        let ada = someone(1);
        let mine = trusted.by(Some(ada));
        let made = format!(
            "CYPHER UNWIND [{{text: 'a', owner: '{ada}'}}] AS row CREATE (n:Note) SET n = row"
        );
        let _made = ask(&mine, &made).await.unwrap();
        for text in [
            "CYPHER UNWIND [{text: 'b', owner: 'someone'}] AS row CREATE (n:Note) SET n = row",
            "CYPHER UNWIND [{text: 'b', owner: 'someone'}] AS row MATCH (n:Note) SET n += row",
            // This takes the owner away.
            "CYPHER UNWIND [{text: 'b'}] AS row MATCH (n:Note) SET n = row",
        ] {
            let refused = ask(&mine, text).await;
            assert!(is_forbidden(&refused), "{text}: {refused:?}");
        }
        assert_eq!(notes(&cluster).await, ["a"]);
        let changed = "CYPHER UNWIND [{text: 'b'}] AS row MATCH (n:Note) SET n += row";
        let _changed = ask(&mine, changed).await.unwrap();
        assert_eq!(notes(&cluster).await, ["b"]);
    });
}

//= docs/queries.md#changing-the-graph
//# A statement changes nothing at all if any part of it was not granted.
#[test]
fn who_was_granted_nothing_of_the_kind_changes_nothing() {
    SimRuntime::with_seed(162).block_on(async {
        let cluster = cluster(162).await;
        let trusted = Queries::new(&cluster);
        let theirs = trusted.by(Some(someone(1)));
        let made = "INSERT (:Note {text: 'a'})";
        let _made = ask(&trusted, made).await.unwrap();
        let read = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        for text in ["MATCH (n) RETURN n", read] {
            // Where nobody granted anything, and where only to see is granted.
            assert!(!theirs.may_write(HERE).await.unwrap());
            let refused = ask(&theirs, made).await;
            let is_denied = matches!(refused, Err(Unanswered::Denied(Denial::Writing)));
            assert!(is_denied, "{refused:?}");
            let seen = ask(&theirs, "MATCH (n) RETURN count(*) AS n").await;
            assert_eq!(seen.unwrap().rows(), [[Value::Int64(1)]]);
            let _granted = ask(&trusted, text).await.unwrap();
        }
        grant(&cluster).await;
        assert!(theirs.may_write(HERE).await.unwrap());
        assert!(trusted.may_write(HERE).await.unwrap());
        for text in [
            Text::gql("CREATE INDEX i FOR (n:Note) ON (n.text)"),
            Text::sql("CREATE TABLE t (k INT PRIMARY KEY)"),
            Text::gql(read),
        ] {
            let none = BTreeMap::new();
            let mut transaction = theirs.begin(HERE);
            for refused in [
                theirs.ask(HERE, text.clone(), &none).await,
                transaction.ask(text.clone(), &none).await,
            ] {
                let is_denied = matches!(refused, Err(Unanswered::Denied(Denial::Declaring)));
                assert!(is_denied, "{text:?}: {refused:?}");
            }
        }
    });
}

/// A name that nothing in the graph goes by, and one that they do not see, are
/// told alike.
#[test]
fn a_name_that_is_hidden_is_told_as_one_that_is_not_there() {
    SimRuntime::with_seed(163).block_on(async {
        let cluster = cluster(163).await;
        let trusted = Queries::new(&cluster);
        let _made = ask(&trusted, "INSERT (:Secret {hidden: 1})").await.unwrap();
        grant(&cluster).await;
        let theirs = trusted.by(Some(someone(1)));
        for name in ["Secret", "Nothing"] {
            let refused = ask(&theirs, &format!("INSERT (:{name})")).await;
            let is_unlearned = matches!(refused, Err(Unanswered::Unfit(Unfit::Refused(_))));
            assert!(is_unlearned, "{refused:?}");
        }
        // Nor is there such a name from then on.
        let known = Arc::new(Known::nothing());
        let late = Queries::knowing(&cluster, Arc::clone(&known));
        let _names = ask(&late, "MATCH (n:Secret) RETURN n").await.unwrap();
        let is_known = |name| format!("{known:?}").contains(name);
        assert_eq!(["Secret", "Nothing"].map(is_known), [true, false]);
        // Whoever may make anything makes the names too.
        let every = "GRANT CREATE ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        let _granted = ask(&trusted, every).await.unwrap();
        for name in ["Secret", "New"] {
            let made = format!("INSERT (:{name} {{of: 'someone'}})");
            let _also = ask(&theirs, &made).await.unwrap();
        }
        let all = "MATCH (n) WHERE n.of = 'someone' RETURN count(*) AS n";
        let all = ask(&trusted, all).await.unwrap();
        assert_eq!(all.rows(), [[Value::Int64(2)]]);
    });
}

#[test]
fn a_transaction_is_of_whoever_asks() {
    SimRuntime::with_seed(164).block_on(async {
        let cluster = cluster(164).await;
        grant(&cluster).await;
        let trusted = Queries::new(&cluster);
        let ada = someone(1);
        let theirs = trusted.by(Some(ada));
        let none = BTreeMap::new();
        let made = |text| Text::gql(format!("INSERT (:Note {{text: '{text}', owner: '{ada}'}})"));
        let changed = Text::gql("MATCH (n:Note) SET n.text = n.text || '!'");

        let mut transaction = theirs.begin(HERE);
        let made_and_told = Text::gql(format!(
            "INSERT (n:Note {{text: 'a', owner: '{ada}'}}) RETURN ELEMENT_ID(n) AS id"
        ));
        let id = transaction.ask(made_and_told, &none).await.unwrap();
        let [Value::Uint64(id)] = id.rows()[0][..] else {
            panic!("an id: {id:?}");
        };
        // What they made is there for them by the id that it was told to have.
        let by_id = format!("MATCH (n) WHERE ELEMENT_ID(n) = {id} RETURN n.text AS text");
        let found = transaction.ask(Text::gql(by_id), &none).await.unwrap();
        assert_eq!(found.rows(), [[Value::Text("a".to_owned())]]);
        let _changed = transaction.ask(changed.clone(), &none).await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(notes(&cluster).await, ["a!"]);

        // What they may do is as it is when all is done.
        let mut late = theirs.begin(HERE);
        let _late = late.ask(made("b"), &none).await.unwrap();
        let revoked = NOTES[2]
            .replacen("GRANT", "REVOKE", 1)
            .replace("TO PUBLIC", "FROM PUBLIC");
        let _revoked = ask(&trusted, &revoked).await.unwrap();
        let told = late.commit().await;
        let is_contended = matches!(told, Err(Unanswered::Broken(Broken::Unread(Contended))));
        assert!(is_contended, "{told:?}");
        let mut anew = theirs.begin(HERE);
        let refused = anew.ask(made("b"), &none).await;
        assert!(is_forbidden(&refused), "{refused:?}");
        let mut other = theirs.begin(HERE);
        let _other = other.ask(changed, &none).await.unwrap();
        other.commit().await.unwrap();
        assert_eq!(notes(&cluster).await, ["a!!"]);
    });
}

#[test]
fn one_who_writes_goes_by_what_was_declared_since() {
    SimRuntime::with_seed(168).block_on(async {
        let cluster = cluster(168).await;
        let trusted = Queries::new(&cluster);
        for text in [
            "INSERT (:Note {text: 'a'})",
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
            "GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
        ] {
            let _done = ask(&trusted, text).await.unwrap();
        }
        let known = Arc::new(Known::nothing());
        let theirs = Queries::knowing(&cluster, Arc::clone(&known)).by(Some(someone(1)));
        let set = "MATCH (n:Note) WHERE n.text = 'a' SET n.text = 'a' RETURN n";
        let _known = ask(&theirs, set).await.unwrap();

        // It is told by the names of now.
        let _label = ask(&trusted, "MATCH (n:Note) SET n:Late").await.unwrap();
        let told = ask(&theirs, set).await.unwrap();
        let [Value::Record(node)] = &told.rows()[0][..] else {
            panic!("a node: {told:?}");
        };
        let labels = ["Note", "Late"].map(|label| Value::Text(label.to_owned()));
        let labels = ("labels".to_owned(), Value::List(labels.to_vec()));
        assert!(node.contains(&labels), "{node:?}");

        let is_known = |index| format!("{known:?}").contains(index);
        let _index = ask(&trusted, "CREATE INDEX texts FOR (n:Note) ON (n.text)")
            .await
            .unwrap();
        assert!(!is_known("texts"));
        let _met = ask(&theirs, set).await.unwrap();
        assert!(is_known("texts"));
        // An index that finds nothing tells of a newer one as well.
        let _other = ask(&trusted, "CREATE INDEX others FOR (n:Note) ON (n.owner)")
            .await
            .unwrap();
        let nothing = "MATCH (n:Note {text: 'z'}) SET n.text = 'b'";
        let _nothing = ask(&theirs, nothing).await.unwrap();
        assert!(is_known("others"));
    });
}

/// Lets everyone change a node and takes that back, again and again: nothing
/// changes it from then on until they may again.
async fn seal(cluster: &Cluster) {
    let trusted = Queries::new(cluster);
    let to = "UPDATE ON GRAPH CURRENT_GRAPH NODES Note {text}";
    let read = "MATCH (n:Note) RETURN n.text AS text";
    for _turn in 0..12 {
        let granted = format!("GRANT {to} TO PUBLIC");
        let _granted = ask(&trusted, &granted).await.unwrap();
        SimRuntime::sleep(Duration::from_millis(150)).await;
        let revoked = format!("REVOKE {to} FROM PUBLIC");
        let _revoked = ask(&trusted, &revoked).await.unwrap();
        let sealed = ask(&trusted, read).await.unwrap();
        SimRuntime::sleep(Duration::from_millis(40)).await;
        let later = ask(&trusted, read).await.unwrap();
        assert_eq!(later, sealed, "nobody might change it");
    }
}

/// Changes the node as one who may, now and then.
async fn change(queries: &Queries<'_, Cluster>, changes: &mut u32) {
    loop {
        SimRuntime::sleep(Duration::from_millis(3)).await;
        let text = "MATCH (n:Note) SET n.text = n.text || '.'";
        match ask(queries, text).await {
            Ok(_) => *changes = changes.saturating_add(1),
            Err(Unanswered::Broken(_) | Unanswered::Denied(_) | Unanswered::Ungranted(_)) => {}
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn nobody_changes_anything_once_they_may_not() {
    for seed in 165..168 {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = cluster(seed).await;
            let trusted = Queries::new(&cluster);
            for text in ["INSERT (:Note {text: ''})", NOTES[0], NOTES[1]] {
                let _done = ask(&trusted, text).await.unwrap();
            }
            let public = trusted.by(None);
            let mut changes = 0;
            let changing = async { change(&public, &mut changes).await };
            // The other goes on for good.
            let _done = select(pin!(seal(&cluster)), pin!(changing)).await;
            assert!(changes > 12, "they did while they might: {changes}");
        });
    }
}

//= docs/queries.md#over-http
//# Such a request takes effect once, however often it arrives.
#[test]
fn what_is_signed_is_done_once() {
    SimRuntime::with_seed(168).block_on(async {
        let cluster = cluster(168).await;
        grant(&cluster).await;
        let trusted = Queries::new(&cluster);
        let ada = someone(1);
        let until = cluster.now().after(Duration::from_secs(60));
        let signed = |named: &[u8]| trusted.signed(ada, Delivery::of(named, until));
        let made = format!("INSERT (n:Note {{text: 'a', owner: '{ada}'}}) RETURN n");
        let first = signed(b"first");
        let (one, other) = join(ask(&first, &made), ask(&first, &made)).await;
        assert_eq!(one.unwrap(), other.unwrap(), "at once");
        let told = ask(&first, &made).await.unwrap();
        assert_eq!(notes(&cluster).await, ["a"]);
        let another = ask(&signed(b"another"), &made).await.unwrap();
        assert_ne!(told, another);
        assert_eq!(notes(&cluster).await, ["a", "a"]);

        // What came to nothing, too.
        let changed = "MATCH (n:Note {text: 'b'}) SET n.text = 'c'";
        let _none = ask(&signed(b"none"), changed).await.unwrap();
        let of_b = made.replace("'a'", "'b'");
        let _made = ask(&trusted, &of_b).await.unwrap();
        let _again = ask(&signed(b"none"), changed).await.unwrap();
        assert_eq!(notes(&cluster).await, ["a", "a", "b"]);

        // An answer that is too long is not kept, but that it is done.
        let long = format!(
            "MATCH (n:Note {{text: 'b'}}) SET n.text = 'd' RETURN '{}' AS long",
            "x".repeat(70_000)
        );
        let long_one = signed(b"long");
        let _long = ask(&long_one, &long).await.unwrap();
        let again = ask(&long_one, &long).await;
        assert!(matches!(again, Err(Unanswered::Unheard)), "{again:?}");
        assert_eq!(notes(&cluster).await, ["a", "a", "d"]);

        // It is forgotten once nobody takes the request any more.
        SimRuntime::sleep(Duration::from_secs(150)).await;
        let _late = ask(&first, &made).await.unwrap();
        assert_eq!(notes(&cluster).await.len(), 4);
        let all = join_all((0..3).map(|_| ask(&first, "MATCH (n:Note) RETURN n"))).await;
        assert!(all.iter().all(Result::is_ok), "reads are read");
    });
}

#[test]
fn numbers_are_for_whoever_may_make_what_has_them() {
    SimRuntime::with_seed(178).block_on(async {
        let cluster = cluster(178).await;
        let trusted = Queries::new(&cluster);
        let none = BTreeMap::new();
        for text in [
            "CREATE TABLE mine (id SERIAL, a TEXT, h SERIAL)",
            "CREATE TABLE yours (id SERIAL, a TEXT)",
            "CREATE SEQUENCE s",
        ] {
            let _made = trusted.ask(HERE, Text::sql(text), &none).await.unwrap();
        }
        for text in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES mine {id, a} TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES yours {id, a} TO PUBLIC",
            "GRANT CREATE ON GRAPH CURRENT_GRAPH NODES mine {a} TO PUBLIC",
        ] {
            let _granted = ask(&trusted, text).await.unwrap();
        }
        let theirs = trusted.by(None);
        let mut memory = Memory::default();
        for (text, wanted) in [
            ("SELECT nextval('mine_id_seq')", 1),
            ("INSERT INTO mine (a) VALUES ('x') RETURNING id::bigint", 2),
        ] {
            let answer = theirs.ask(HERE, Text::sql(text), &none).await.unwrap();
            assert_eq!(answer.rows(), [[Value::Int64(wanted)]], "{text}");
            memory.keep(answer.recalled(), Whose::Shared);
            assert_eq!(memory.last(), Some(wanted), "nothing tells of the other");
        }
        let hidden = trusted.sequence(HERE, &["mine", "h"]).await;
        assert_eq!(
            memory.current(&hidden.unwrap().unwrap(), Whose::Shared),
            None
        );
        for text in [
            "SELECT nextval('yours_id_seq')",
            "INSERT INTO yours (a) VALUES ('x')",
            "SELECT setval('mine_id_seq', 9)",
        ] {
            let refused = theirs.ask(HERE, Text::sql(text), &none).await;
            assert!(is_forbidden(&refused), "{text}: {refused:?}");
        }
        for text in ["SELECT nextval('s')", "SELECT nextval('mine_h_seq')"] {
            let refused = theirs.ask(HERE, Text::sql(text), &none).await;
            let why = refused.unwrap_err().to_string();
            assert!(why.contains("does not exist"), "{why}");
        }
        for names in [&["s"][..], &["mine", "h"]] {
            let found = theirs.sequence(HERE, names).await;
            assert!(found.is_err(), "{names:?}: {found:?}");
        }
        let seen = theirs.sequence(HERE, &["mine", "id"]).await.unwrap();
        assert!(seen.is_some_and(|seen| memory.current(&seen, Whose::Shared) == Some(2)));

        let mut within = theirs.begin(HERE);
        let next = Text::sql("INSERT INTO mine (a) VALUES ('y') RETURNING id");
        let answer = within.ask(next, &none).await.unwrap();
        memory.keep(answer.recalled(), Whose::Shared);
        assert_eq!(memory.last(), Some(3));
        let found = within.sequence(&["s"]).await;
        assert!(found.is_err(), "{found:?}");
        // None was taken in vain.
        let one = Text::sql("SELECT nextval('yours_id_seq')");
        let given = trusted.ask(HERE, one, &none).await.unwrap();
        assert_eq!(given.rows(), [[Value::Int64(1)]]);
    });
}
