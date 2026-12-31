//! Rows that name rows of other tables, on more shards than one.

use std::collections::BTreeMap;

use futures_util::future::join3;
use oleaph_query::{Queries, Text, Unanswered, Value};
use oleaph_sim::Cluster;

use super::{Asked, over, text};
use crate::graph::HERE;

const TEAM: &str = "CREATE TABLE team (id INTEGER PRIMARY KEY, says TEXT)";
const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, team INTEGER)";
const REFER: &str = "ALTER TABLE person ADD CONSTRAINT own FOREIGN KEY (team) REFERENCES team";

#[test]
fn rows_name_what_is_there_and_go_with_it() {
    over(350, async |cluster| {
        let asked = Asked(cluster);
        asked.does(TEAM).await;
        asked
            .does(
                "CREATE TABLE person (id INTEGER PRIMARY KEY, \
                 team INTEGER REFERENCES team ON DELETE CASCADE)",
            )
            .await;
        asked
            .does("INSERT INTO team VALUES (1, 'a'), (2, 'b')")
            .await;
        asked
            .does("INSERT INTO person VALUES (10, 1), (11, 1), (12, 2)")
            .await;
        let gone = "person_team_fkey that is not there";
        asked
            .sql_fails("INSERT INTO person VALUES (13, 3)", gone)
            .await;
        asked
            .gql_fails("INSERT (:person {id: 13, team: 3})", gone)
            .await;
        asked
            .sql_fails("UPDATE team SET id = 4 WHERE id = 1", "name this one by")
            .await;
        asked.writes("MATCH (t:team {id: 1}) DELETE t").await;
        let left = asked.sql("SELECT id FROM person").await;
        assert_eq!(left, [[Value::Int32(12)]]);
        asked.sql_fails("DROP TABLE team", "person_team_fkey").await;
        asked.does("DELETE FROM team").await;
        asked.does("DROP TABLE team CASCADE").await;
        asked.does("INSERT INTO person VALUES (13, 3)").await;
    });
}

#[test]
fn a_reference_to_what_is_not_there_does_not_come_to_be() {
    over(351, async |cluster| {
        let asked = Asked(cluster);
        asked.does(TEAM).await;
        asked.does(PERSON).await;
        asked.does("INSERT INTO team VALUES (1, 'a')").await;
        asked
            .does("INSERT INTO person VALUES (10, 1), (11, 2)")
            .await;
        asked.sql_fails(REFER, "own that is not there").await;
        // Nothing of it is left behind.
        asked.does("INSERT INTO person VALUES (12, 3)").await;
        asked.does("DELETE FROM person WHERE id > 10").await;
        asked.does(REFER).await;
        asked.sql_fails(REFER, "own").await;
        asked
            .sql_fails("DELETE FROM team", "name this one by own")
            .await;
        // The index that finds who names it goes by a name, and by none again.
        asked.sql_fails("DROP INDEX own", "own").await;
        asked.does("CREATE INDEX mine ON person (team)").await;
        asked.does("DROP INDEX mine").await;
        asked
            .sql_fails("DELETE FROM team", "name this one by own")
            .await;
        asked.does("ALTER TABLE person DROP CONSTRAINT own").await;
        asked.does("DELETE FROM team").await;
        asked.does("CREATE INDEX own ON person (team)").await;
    });
}

/// Has each of `texts` done, or not, and says how many were.
pub(super) async fn busy(cluster: &Cluster, texts: Vec<String>) -> usize {
    let queries = Queries::new(cluster);
    let mut done = 0;
    for said in texts {
        match queries
            .ask(HERE, Text::sql(&said), &BTreeMap::default())
            .await
        {
            Ok(_) => done += 1,
            Err(Unanswered::Broken(_) | Unanswered::Breach { .. }) => {}
            Err(error) => panic!("{said}: {error}"),
        }
    }
    done
}

#[test]
fn nobody_names_what_goes_while_others_write() {
    for seed in 352..354 {
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            asked.does(TEAM).await;
            asked.does(PERSON).await;
            let teams: Vec<_> = (0..8).map(|id| format!("({id}, 'x')")).collect();
            let teams = format!("INSERT INTO team VALUES {}", teams.join(", "));
            asked.does(&teams).await;
            let people = (0..8).map(|id| format!("INSERT INTO person VALUES ({id}, {id})"));
            let gone = (0..8).rev();
            let gone = gone.map(|id| format!("DELETE FROM team WHERE id = {id}"));
            let refer = asked.ask(Text::sql(REFER));
            let (came, went, bound) = Box::pin(join3(
                busy(cluster, people.collect()),
                busy(cluster, gone.collect()),
                refer,
            ))
            .await;
            assert!(came + went >= 8, "{came} came and {went} went");
            let orphans = "SELECT p.id FROM person p LEFT JOIN team t ON p.team = t.id \
                           WHERE t.id IS NULL";
            let orphans = asked.sql(orphans).await;
            match bound {
                Ok(_) => assert_eq!(orphans, Vec::<Vec<Value>>::new()),
                Err(Unanswered::Broken(_) | Unanswered::Breach { .. }) => {
                    assert_ne!(orphans, Vec::<Vec<Value>>::new());
                    let says = asked.sql("SELECT says FROM team LIMIT 1").await;
                    assert!(says.iter().all(|row| *row == [text("x")]));
                }
                Err(error) => panic!("{REFER}: {error}"),
            }
        });
    }
}

#[test]
fn nobody_names_what_goes_at_the_same_time() {
    over(355, async |cluster| {
        let asked = Asked(cluster);
        asked.does(TEAM).await;
        asked.does(PERSON).await;
        asked.does(REFER).await;
        for id in 0..12 {
            asked
                .does(&format!("INSERT INTO team VALUES ({id}, 'x')"))
                .await;
            let named = vec![format!("INSERT INTO person VALUES ({id}, {id})")];
            let gone = vec![format!("DELETE FROM team WHERE id = {id}")];
            let nothing = async {};
            let (named, gone, ()) =
                Box::pin(join3(busy(cluster, named), busy(cluster, gone), nothing)).await;
            assert_eq!(named + gone, 1, "one comes first, and the other fails");
        }
    });
}

#[test]
fn a_reference_binds_what_is_written_and_later_all() {
    over(786, async |cluster| {
        let asked = Asked(cluster);
        asked.does(TEAM).await;
        asked.does(PERSON).await;
        asked.does("INSERT INTO team VALUES (1, 'a')").await;
        asked
            .does("INSERT INTO person VALUES (10, 1), (11, 2)")
            .await;
        asked.does(&format!("{REFER} NOT VALID")).await;
        let gone = "by own that is not there";
        asked
            .sql_fails("INSERT INTO person VALUES (12, 2)", gone)
            .await;
        // Whoever goes is looked for already.
        asked
            .sql_fails("DELETE FROM team WHERE id = 1", "name this one by")
            .await;
        let all = "ALTER TABLE person VALIDATE CONSTRAINT own";
        asked.sql_fails(all, "own").await;
        asked.does("INSERT INTO team VALUES (2, 'b')").await;
        asked.does(all).await;
        asked
            .sql_fails("DELETE FROM team WHERE id = 2", "name this one by")
            .await;
    });
}
