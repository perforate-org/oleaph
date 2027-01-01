//! Queries whose answers are written out.

use std::collections::BTreeMap;
use std::thread;
use std::time::Duration;

use oleaph_gql::{
    Answer, Answered, Broken, Catalog, NOW, Named, Parsed, Query, Refused, ResultColumn, Text,
    USER, Unfit, Value,
};
use oleaph_graph::GlobalVertexId;

use crate::graph::{Failed, Held, Link, Node, name};

/// Who is in the graph, with their ages.
const PEOPLE: [(&str, Option<i64>); 4] = [
    ("Ada", Some(31)),
    ("Bob", Some(25)),
    ("Cyd", Some(40)),
    ("Dan", None),
];
const CITIES: [&str; 2] = ["Rome", "Oslo"];
const EDGES: [(usize, &str, usize); 8] = [
    (0, "KNOWS", 1),
    (0, "KNOWS", 2),
    (1, "KNOWS", 2),
    (2, "KNOWS", 0),
    (2, "KNOWS", 3),
    (0, "LIVES", 4),
    (1, "LIVES", 4),
    (2, "LIVES", 5),
];

/// Queries, and their rows in the order of the text they come to.
const ANSWERS: &[(&str, &str)] = &[
    (
        "MATCH (n:Person) LET k = n.age + 1 RETURN * NEXT FILTER k > 30 RETURN n.name, k",
        "Ada, 32; Cyd, 41",
    ),
    // It is asked for nothing.
    ("MATCH (n:Person) FINISH", ""),
    // What to begin with.
    ("RETURN 1 + 2 AS three", "3"),
    ("MATCH (n) RETURN n.name", "Ada; Bob; Cyd; Dan; Oslo; Rome"),
    ("MATCH (n:Person) RETURN n.name", "Ada; Bob; Cyd; Dan"),
    ("MATCH (n:Admin&Person) RETURN n.name", "Ada"),
    ("MATCH (n:Admin|City) RETURN n.name", "Ada; Oslo; Rome"),
    ("MATCH (n:!Person) RETURN n.name", "Oslo; Rome"),
    ("MATCH (n:Ghost) RETURN n.name", ""),
    ("MATCH (n {name: 'Bob'}) RETURN n.age", "25"),
    ("MATCH (n:Person) RETURN n.nothing", "-; -; -; -"),
    // Conditions.
    (
        "MATCH (n:Person) WHERE n.age > 30 RETURN n.name",
        "Ada; Cyd",
    ),
    ("MATCH (n:Person) WHERE NOT n.age > 30 RETURN n.name", "Bob"),
    ("MATCH (n:Person) WHERE n.age IS NULL RETURN n.name", "Dan"),
    (
        "MATCH (n:Person) WHERE n.age IS NOT NULL AND n.age <> 25 RETURN n.name",
        "Ada; Cyd",
    ),
    (
        "MATCH (n:Person) WHERE n.age = 25 OR n.name = 'Dan' RETURN n.name",
        "Bob; Dan",
    ),
    ("MATCH (n:Person) WHERE n.age > $least RETURN n.name", "Cyd"),
    (
        "MATCH (n:Person) WHERE any(x IN ['Bob', 'Cyd'] WHERE n.name = x) RETURN n.name",
        "Bob; Cyd",
    ),
    (
        "RETURN any(x IN [1, 2] WHERE x = 2) AS a, any(x IN [1, 2] WHERE x = 3) AS b, \
         any(x IN [1, NULL] WHERE x = 1) AS c, any(x IN [NULL, 1] WHERE x = 2) AS d, \
         any(x IN [] WHERE x = 1) AS e, any(x IN NULL WHERE x = 1) AS f",
        "true, false, true, -, false, -",
    ),
    (
        "RETURN all(x IN [1, 2] WHERE x > 0) AS a, all(x IN [1, 2] WHERE x > 1) AS b, \
         all(x IN [1, NULL] WHERE x > 0) AS c, all(x IN [NULL, 1] WHERE x > 1) AS d, \
         all(x IN [] WHERE x > 0) AS e",
        "true, false, -, false, true",
    ),
    (
        "RETURN none(x IN [1, 2] WHERE x > 2) AS a, none(x IN [1, 2] WHERE x > 1) AS b, \
         none(x IN [1, NULL] WHERE x > 1) AS c, single(x IN [1, 2] WHERE x > 1) AS d, \
         single(x IN [1, 2] WHERE x > 0) AS e, single(x IN [1, 2] WHERE x > 2) AS f, \
         single(x IN [2, NULL] WHERE x > 1) AS g, single(x IN [2, NULL, 3] WHERE x > 1) AS h",
        "true, false, -, true, false, false, -, false",
    ),
    (
        "MATCH (n) WHERE n IS LABELED City RETURN n.name",
        "Oslo; Rome",
    ),
    (
        "MATCH (n:Person) WHERE n IS NOT LABELED Admin RETURN n.name",
        "Bob; Cyd; Dan",
    ),
    // Hops.
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "Ada, Bob; Ada, Cyd; Bob, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    ("MATCH (a {name: 'Ada'})<-[:KNOWS]-(b) RETURN b.name", "Cyd"),
    // Nodes without a name are not one.
    ("MATCH (), (:Admin) RETURN count(*) AS some", "6"),
    (
        "MATCH ()-[:KNOWS]->(b), ()-[:KNOWS]->(b) RETURN count(*) AS some",
        "7",
    ),
    (
        "MATCH ()-[:KNOWS]->(b) MATCH ()-[:KNOWS]->(b) RETURN count(*) AS some",
        "7",
    ),
    (
        "MATCH (a {name: 'Ada'})-[:KNOWS]-(b) RETURN b.name",
        "Bob; Cyd; Cyd",
    ),
    (
        "MATCH (a {name: 'Ada'})-[]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a {name: 'Ada'})-[:KNOWS|LIVES]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a {name: 'Ada'})-[:!KNOWS]->(b) RETURN b.name",
        "Rome",
    ),
    ("MATCH (a {name: 'Ada'})-[:GHOST]->(b) RETURN b.name", ""),
    ("MATCH (a {name: 'Ada'})~[:KNOWS]~(b) RETURN b.name", ""),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:LIVES]->(c) RETURN a.name, c.name",
        "Ada, Oslo; Ada, Rome; Bob, Oslo; Cyd, Rome",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(a) RETURN a.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a)-[:LIVES]->(c)<-[:LIVES]-(b) WHERE a.name < b.name RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome",
    ),
    (
        "MATCH (a:Admin), (c:City) RETURN a.name, c.name",
        "Ada, Oslo; Ada, Rome",
    ),
    (
        "MATCH (a:Admin) MATCH (a)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    ("MATCH (a:Admin)-[e:LIVES]->(c) RETURN e", "LIVES(Ada Rome)"),
    ("MATCH (a:Admin)-[e:LIVES]->(c) RETURN e.name", "-"),
    // Walks.
    (
        "MATCH (a:Admin)-[:KNOWS]->{1,2}(b) RETURN b.name",
        "Ada; Bob; Cyd; Cyd; Dan",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->{0,1}(b) RETURN b.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->{2}(b) RETURN b.name",
        "Ada; Cyd; Dan",
    ),
    (
        "MATCH TRAIL (a:Admin)-[:KNOWS]->*(b:Person {name: 'Dan'}) RETURN b.name",
        "Dan; Dan; Dan; Dan",
    ),
    (
        "MATCH p = (a:Admin)-[:LIVES]->{1,1}(c) RETURN path_length(p)",
        "1",
    ),
    (
        "MATCH p = (a:Admin)-[:KNOWS]->{2}(b:Person {name: 'Dan'}) RETURN p, elements(p) AS parts",
        "{nodes: [(Ada) (Cyd) (Dan)], edges: [KNOWS(Ada Cyd) KNOWS(Cyd Dan)]}, [(Ada) KNOWS(Ada Cyd) (Cyd) KNOWS(Cyd Dan) (Dan)]",
    ),
    (
        "MATCH p = (a:Admin)-[:KNOWS]->{2}(b:Person {name: 'Dan'}) RETURN path_length(p)",
        "2",
    ),
    // The shortest of them.
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->*(b) RETURN b.name, path_length(p)",
        "Ada, 0; Bob, 1; Cyd, 1; Dan, 2",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->+(b) RETURN b.name, path_length(p)",
        "Ada, 2; Bob, 1; Cyd, 1; Dan, 2",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->+(b:Person) WHERE b.name = 'Dan' RETURN p",
        "{nodes: [(Ada) (Cyd) (Dan)], edges: [KNOWS(Ada Cyd) KNOWS(Cyd Dan)]}",
    ),
    (
        "MATCH ALL SHORTEST (a:Admin)-[e:KNOWS]->*(b {name: 'Dan'}) RETURN e",
        "[KNOWS(Ada Cyd) KNOWS(Cyd Dan)]",
    ),
    // An edge that is not repeated is no list.
    (
        "MATCH ANY SHORTEST (a:Admin)-[e:KNOWS]->(b {name: 'Cyd'}) RETURN e",
        "KNOWS(Ada Cyd)",
    ),
    (
        "MATCH ANY SHORTEST (a:Admin)((u)-[:KNOWS]->(v))+(b {name: 'Dan'}) RETURN u, v",
        "[(Ada) (Cyd)], [(Cyd) (Dan)]",
    ),
    (
        "MATCH ANY SHORTEST (a:Person {name: 'Dan'})-[:KNOWS]->+(b:Admin) RETURN b.name",
        "",
    ),
    (
        "MATCH p = ALL SHORTEST TRAIL (a:Admin)-[:KNOWS]-+(b) RETURN b.name, path_length(p)",
        "Ada, 2; Ada, 2; Bob, 1; Cyd, 1; Cyd, 1; Dan, 2; Dan, 2",
    ),
    // A walk may go back by the edge that it came by.
    (
        "MATCH p = ALL SHORTEST (a:Admin)-[:KNOWS]-+(a) RETURN path_length(p)",
        "2; 2; 2; 2; 2",
    ),
    (
        "MATCH p = ANY SHORTEST SIMPLE (a:Person {name: 'Dan'})-[:KNOWS]-+(a) RETURN path_length(p)",
        "2",
    ),
    (
        "MATCH p = ANY SHORTEST TRAIL (a:Person {name: 'Dan'})-[:KNOWS]-+(a) RETURN path_length(p)",
        "",
    ),
    (
        "MATCH p = ANY SHORTEST ACYCLIC (a:Admin)-[:KNOWS]-+(b) RETURN b.name, path_length(p)",
        "Bob, 1; Cyd, 1; Dan, 2",
    ),
    (
        "MATCH p = ALL SHORTEST (a:Admin)-[]->*(b:City) RETURN b.name, path_length(p)",
        "Oslo, 2; Rome, 1",
    ),
    (
        "MATCH p = SHORTEST 2 (a:Admin)-[:KNOWS]->{1,4}(b {name: 'Dan'}) RETURN path_length(p)",
        "2; 3",
    ),
    (
        "MATCH p = SHORTEST 2 GROUP (a:Admin)-[:KNOWS]->{1,4}(b {name: 'Dan'}) RETURN path_length(p)",
        "2; 3",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->{2,4}(b) RETURN b.name, path_length(p)",
        "Ada, 2; Bob, 3; Cyd, 2; Dan, 2",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->{1,1}(b) RETURN b.name, path_length(p)",
        "Bob, 1; Cyd, 1",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->*(a) RETURN path_length(p)",
        "0",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->+(a) RETURN path_length(p)",
        "2",
    ),
    (
        "MATCH (a:Person), (b:Person) MATCH p = ANY SHORTEST (a)-[:KNOWS]->*(b) RETURN a.name, sum(path_length(p)) AS far",
        "Ada, 4; Bob, 5; Cyd, 4; Dan, 0",
    ),
    (
        "MATCH p = ANY SHORTEST (:Admin)-[:KNOWS]->*(:Person) RETURN path_length(p)",
        "0; 1; 1; 2",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[e:KNOWS|LIVES]->*(b) RETURN b.name",
        "Ada; Bob; Cyd; Dan; Oslo; Rome",
    ),
    // Parts of the graph as values.
    (
        "MATCH (a:Admin)-[:LIVES]->(c) RETURN [a, c] AS both, RECORD {who: a.name, home: c} AS all",
        "[(Ada) (Rome)], {who: Ada, home: (Rome)}",
    ),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c) RETURN a IS SOURCE OF e, c IS SOURCE OF e, c IS DESTINATION OF e, e IS DIRECTED",
        "true, false, true, true",
    ),
    (
        "MATCH (a:Admin), (b:City) RETURN SAME(a, b), SAME(a, a), ALL_DIFFERENT(a, b), ALL_DIFFERENT(a, b, a)",
        "false, true, true, false; false, true, true, false",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) MATCH (b)-[:KNOWS]->(c) RETURN count(DISTINCT c) AS n, count(*) AS all",
        "3, 3",
    ),
    (
        "MATCH (a:Admin) RETURN a.age + 1, a.age + 2 UNION RETURN 3 + 4, 5 + 6",
        "32, 33; 7, 11",
    ),
    (
        "MATCH (a:Person), (b) WHERE ELEMENT_ID(a) = ELEMENT_ID(b) RETURN b.name",
        "Ada; Bob; Cyd; Dan",
    ),
    // Patterns side by side.
    (
        "MATCH (a:Admin)-[:KNOWS]->() MATCH (a)-[:LIVES]->() RETURN a.name",
        "Ada; Ada",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (a)-[:LIVES]->(c:City) RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome; Ada, Cyd, Rome; Bob, Cyd, Rome; Cyd, Ada, Oslo; Cyd, Dan, Oslo",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) MATCH (a:Person)-[:LIVES]->(c) RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome; Ada, Cyd, Rome; Bob, Cyd, Rome; Cyd, Ada, Oslo; Cyd, Dan, Oslo",
    ),
    // Lists.
    (
        "FOR x IN [5, 6] WITH ORDINALITY i RETURN x, i",
        "5, 1; 6, 2",
    ),
    ("FOR x IN $nothing RETURN x", ""),
    ("FOR x IN [5, 6] WITH OFFSET i RETURN x, i", "5, 0; 6, 1"),
    // What need not be there.
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:LIVES]->(c) RETURN a.name, c.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Dan, -",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:KNOWS]->(b) RETURN count(*) AS friends } RETURN a.name, friends",
        "Ada, 2; Bob, 1; Cyd, 2; Dan, 0",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS home } RETURN a.name, home",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
    ),
    (
        "MATCH (a:Person) OPTIONAL CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS home } RETURN a.name, home",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Dan, -",
    ),
    // Queries within expressions.
    (
        "MATCH (a:Person) WHERE EXISTS { (a)-[:LIVES]->() } RETURN a.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a:Person) WHERE NOT EXISTS { (a)-[:LIVES]->() } RETURN a.name",
        "Dan",
    ),
    (
        "MATCH (a:Person WHERE EXISTS { (a)-[:KNOWS]->(b WHERE b.age IS NULL) }) RETURN a.name",
        "Cyd",
    ),
    (
        "MATCH (a:Person) WHERE a.age IS NULL OR EXISTS { MATCH (a)-[:LIVES]->(c) WHERE c.name = 'Oslo' RETURN c } RETURN a.name",
        "Cyd; Dan",
    ),
    (
        "MATCH (a:Person) WHERE EXISTS { MATCH (a)-[:KNOWS]->(b) WHERE EXISTS { MATCH (b)-[:LIVES]->(c)<-[:LIVES]-(a) } } RETURN a.name",
        "Ada",
    ),
    (
        "MATCH (a:Person) RETURN a.name, EXISTS { (a)-[:KNOWS]->(:Admin) } AS e",
        "Ada, false; Bob, false; Cyd, true; Dan, false",
    ),
    (
        "MATCH (a:Person) RETURN a.name, VALUE { MATCH (a)-[:KNOWS]->(b) RETURN count(*) } AS n",
        "Ada, 2; Bob, 1; Cyd, 2; Dan, 0",
    ),
    (
        "MATCH (a:Person) RETURN a.name, VALUE { MATCH (a)-[:LIVES]->(c) RETURN c.name } AS home",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Dan, -",
    ),
    (
        "MATCH (a:Person) RETURN a.name, VALUE { MATCH (a)-[:KNOWS]->(b) RETURN b.name AS name ORDER BY name DESC LIMIT 1 } AS last",
        "Ada, Cyd; Bob, Cyd; Cyd, Dan; Dan, -",
    ),
    (
        "MATCH (a:Person) RETURN a.name, VALUE { MATCH (a)-[:KNOWS]->(b) RETURN max(b.age) + 1 } AS n",
        "Ada, 41; Bob, 41; Cyd, 32; Dan, -",
    ),
    (
        "MATCH (a:Person)-[:LIVES]->(c) RETURN c.name, count(*) AS n, EXISTS { (c)<-[:LIVES]-(:Admin) } AS e GROUP BY c",
        "Oslo, 1, false; Rome, 2, true",
    ),
    (
        "MATCH (a:Person) RETURN sum(VALUE { MATCH (a)-[:KNOWS]->(b) RETURN count(*) }) AS n",
        "5",
    ),
    (
        "MATCH (a:Admin) LET n = VALUE { MATCH (b:Person) WHERE b.age > a.age RETURN b.name } RETURN n",
        "Cyd",
    ),
    (
        "MATCH (a:Admin) WHERE EXISTS { (a)-[:LIVES]->() } RETURN *",
        "(Ada)",
    ),
    (
        "MATCH (c:City) RETURN c.name AS n NEXT RETURN n, VALUE { MATCH (p)-[:LIVES]->(c) WHERE c.name = n RETURN count(p) } AS of",
        "Oslo, 1; Rome, 2",
    ),
    // What others say the same of.
    (
        "MATCH p = (a:Admin)-[:KNOWS]->(b)-[:LIVES]->(c) RETURN b.name, c.name, PATH_LENGTH(p) AS n",
        "Bob, Rome, 2; Cyd, Oslo, 2",
    ),
    (
        "MATCH p = (a:Admin)-[:KNOWS]->{1,2}(b)-[:LIVES]->(c {name: 'Oslo'}) WHERE PATH_LENGTH(p) = 3 RETURN PATH_LENGTH(p) AS n, CARDINALITY(ELEMENTS(p)) AS all",
        "3, 7",
    ),
    (
        "OPTIONAL MATCH p = (a:Ghost)-[:KNOWS]->(b) RETURN PATH_LENGTH(p) AS n",
        "-",
    ),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c) RETURN PATH_LENGTH(PATH[a, e, c]) AS n, PATH[a] = PATH[a] AS is",
        "1, true",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) | (a:Admin)-[:LIVES]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) | (a:Admin)-[]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) |+| (a:Admin)-[]->(b) RETURN b.name",
        "Bob; Bob; Cyd; Cyd; Rome",
    ),
    (
        "MATCH (a:Admin) MATCH (a)-[:KNOWS]->(b) |+| (a)-[:LIVES]->(c) WHERE a.age > 1 RETURN b.name, c.name",
        "-, Rome; Bob, -; Cyd, -",
    ),
    (
        "MATCH ALL PATHS (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (a:Person) OPTIONAL { MATCH (a)-[:KNOWS]->(b) MATCH (b)-[:LIVES]->(c {name: 'Rome'}) } RETURN a.name, b.name",
        "Ada, Bob; Bob, -; Cyd, Ada; Dan, -",
    ),
    (
        "SELECT n.name AS who FROM CURRENT_GRAPH MATCH (n:Person) WHERE n.age > 30",
        "Ada; Cyd",
    ),
    ("VALUE x = 1 MATCH (n:Admin) RETURN n.age + x AS y", "32"),
    // Results.
    (
        "MATCH (n:Person) RETURN count(*) AS all, count(n.age) AS aged, sum(n.age) AS sum, min(n.age) AS min, max(n.age) AS max",
        "4, 3, 96, 25, 40",
    ),
    ("MATCH (n) RETURN count(*) AS all, count(n) AS n", "6, 6"),
    ("MATCH (n:Person) RETURN count(n) AS n", "4"),
    ("MATCH (n:Ghost) RETURN count(n) AS n", "0"),
    ("MATCH ()-[e:KNOWS]->() RETURN count(e) AS n", "5"),
    ("MATCH ()-[:GHOST]->() RETURN count(*) AS n", "0"),
    (
        "MATCH (:Person), ()-[:KNOWS]->() RETURN count(*) AS n",
        "20",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, count(b) AS n GROUP BY a.name",
        "Ada, 2; Bob, 1; Cyd, 2",
    ),
    (
        "MATCH (a)<-[:KNOWS]-(b) RETURN a.name, count(*) AS n GROUP BY a.name",
        "Ada, 1; Bob, 1; Cyd, 2; Dan, 1",
    ),
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:KNOWS]->(b) RETURN a.name, count(b) AS n, count(*) AS all GROUP BY a.name",
        "Ada, 2, 2; Bob, 1, 1; Cyd, 2, 2; Dan, 0, 1",
    ),
    (
        "MATCH (a)-[:KNOWS]->()-[:KNOWS]->() RETURN a.name, count(*) AS n, sum(a.age) AS sum GROUP BY a.name",
        "Ada, 3, 93; Bob, 2, 50; Cyd, 2, 80",
    ),
    (
        "MATCH (n:Ghost) RETURN count(*) AS all, sum(n.age) AS sum",
        "0, -",
    ),
    (
        "MATCH (a)-[:LIVES]->(c) RETURN c.name, count(*) AS homes GROUP BY c.name",
        "Oslo, 1; Rome, 2",
    ),
    (
        "MATCH (a)-[:LIVES]->(c) RETURN c.name, count(*) AS homes",
        "Oslo, 1; Rome, 2",
    ),
    (
        "MATCH (a)-[:LIVES]->(c) RETURN c.name AS city, collect_list(a.age) AS ages GROUP BY c.name",
        "Oslo, [40]; Rome, [31 25]",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN DISTINCT a.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN count(DISTINCT a) AS who",
        "3",
    ),
    ("FOR n IN [3, 1, 2] RETURN n * 2 AS twice", "2; 4; 6"),
    (
        "MATCH (n:Person) LET next = n.age + 1 RETURN next",
        "-; 26; 32; 41",
    ),
    (
        "MATCH (n:Admin) RETURN n.name UNION ALL MATCH (n:City) RETURN n.name",
        "Ada; Oslo; Rome",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name EXCEPT ALL MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Ada; Cyd; Dan",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name INTERSECT ALL MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:LIVES]->(c) LET is = c IS LABELED City RETURN a.name, is",
        "Ada, true; Bob, true; Cyd, true; Dan, -",
    ),
    (
        "MATCH (a:Admin)-[:LIVES]->(c) YIELD c MATCH (a:Admin)-[:KNOWS]->(b) RETURN c.name, a.name, b.name",
        "Rome, Ada, Bob; Rome, Ada, Cyd",
    ),
    (
        "MATCH (a:Admin)-[:LIVES]->(c) CALL (a) { MATCH (c:City) RETURN count(*) AS n } RETURN n",
        "2",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name INTERSECT MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (:Admin)-[e]->(b) LET is = e IS LABELED KNOWS RETURN b.name, is",
        "Bob, true; Cyd, true; Rome, false",
    ),
    (
        "MATCH (n:Person) RETURN n.name EXCEPT MATCH (n:Admin) RETURN n.name",
        "Bob; Cyd; Dan",
    ),
    (
        "MATCH (n:Person) RETURN n NEXT MATCH (n)-[:LIVES]->(c) RETURN n.name, c.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS at, 'home' AS kind UNION ALL MATCH (a)-[:KNOWS]->(b) RETURN b.name AS at, 'friend' AS kind } LET one = 1 RETURN a.name, at, kind, one",
        "Ada, Bob, friend, 1; Ada, Cyd, friend, 1; Ada, Rome, home, 1; Bob, Cyd, friend, 1; Bob, Rome, home, 1; Cyd, Ada, friend, 1; Cyd, Dan, friend, 1; Cyd, Oslo, home, 1",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) RETURN DISTINCT b NEXT RETURN count(*) AS n",
        "4",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) RETURN DISTINCT b AS a NEXT MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "Ada, Bob; Ada, Cyd; Bob, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    (
        "MATCH (a:Person)-[:LIVES]->(c) RETURN a.name AS a, a.age AS b, c.name AS c UNION ALL MATCH (a:Admin) RETURN a.name AS a, 1 AS b, 'here' AS c NEXT LET d = 7 RETURN a, b, c, d",
        "Ada, 1, here, 7; Ada, 31, Rome, 7; Bob, 25, Rome, 7; Cyd, 40, Oslo, 7",
    ),
    (
        "MATCH (n:Person) RETURN CASE WHEN n.age > 30 THEN 'old' ELSE 'young' END AS is",
        "old; old; young; young",
    ),
    (
        "MATCH (n:Admin) RETURN upper(n.name) || '!' AS loud, char_length(n.name) AS length",
        "ADA!, 3",
    ),
    ("MATCH (n:Admin) RETURN n", "(Ada)"),
    (
        "MATCH (a:Admin)((u)-[e:KNOWS]->(v) WHERE u.age < v.age){1,3}(b) RETURN b.name",
        "Cyd",
    ),
    (
        "MATCH (a {name: 'Bob'})((u)-[:KNOWS]->(v WHERE v.age > 30)){1,2}(b) RETURN b.name",
        "Ada; Cyd",
    ),
    (
        "MATCH (a:Admin)((u)-[e:KNOWS WHERE e IS LABELED KNOWS]->(v) WHERE u.age < v.age){1,3}(b) RETURN b.name",
        "Cyd",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(a), TRAIL (d:Admin)-[:KNOWS]->+(b) RETURN count(*) AS n",
        "8",
    ),
    (
        "MATCH (a:Admin)(()-[]->(:Person)){1}(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (a:Person)((u)-[:KNOWS]->(v) WHERE v.age > a.age){1,2}(b) RETURN a.name, b.name",
        "Ada, Cyd; Bob, Ada; Bob, Cyd",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->?(b) RETURN b.name, e IS NULL AS n",
        "Ada, true; Bob, false; Cyd, false",
    ),
    (
        "MATCH (a:Admin)((u)-[:KNOWS]->(v)){2}(b) RETURN b.name, u[1].name AS u, v[0].name AS v",
        "Ada, Cyd, Cyd; Cyd, Bob, Bob; Dan, Cyd, Cyd",
    ),
    (
        "MATCH ACYCLIC (a:Admin)-[:KNOWS]->+(b) RETURN b.name",
        "Bob; Cyd; Cyd; Dan; Dan",
    ),
    (
        "MATCH SIMPLE (a:Admin)-[:KNOWS]->+(b) RETURN b.name",
        "Ada; Ada; Bob; Cyd; Cyd; Dan; Dan",
    ),
    (
        "MATCH ACYCLIC (a:Admin)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(d) RETURN d.name",
        "Dan",
    ),
    (
        "MATCH SIMPLE (a:Admin)-[:KNOWS]->(b)-[:KNOWS]->{2}(d) RETURN d.name",
        "Ada; Dan",
    ),
    (
        "MATCH ANY SHORTEST (a:Admin)-[e:KNOWS]->*(b {name: 'Dan'}) RETURN e",
        "[KNOWS(Ada Cyd) KNOWS(Cyd Dan)]",
    ),
    (
        "MATCH p = ALL SHORTEST (a:Admin)-[:KNOWS]-+(b {name: 'Dan'}) RETURN PATH_LENGTH(p) AS n",
        "2; 2",
    ),
    (
        "MATCH p = SHORTEST 2 (a:Admin)-[:KNOWS]->+(b:Person {name: 'Dan'}) RETURN PATH_LENGTH(p) AS n",
        "2; 3",
    ),
    (
        "MATCH p = SHORTEST 3 GROUPS (a:Admin)-[:KNOWS]->+(b:Person {name: 'Dan'}) RETURN PATH_LENGTH(p) AS n",
        "2; 3; 4",
    ),
    (
        "MATCH p = SHORTEST 1 GROUP (a:Admin)-[:KNOWS]->{3,}(b:Person {name: 'Cyd'}) RETURN PATH_LENGTH(p) AS n",
        "3",
    ),
    (
        "MATCH p = ALL SHORTEST TRAIL (a:Admin)-[:KNOWS]->{3,}(b:Person {name: 'Cyd'}) RETURN PATH_LENGTH(p) AS n",
        "4; 4",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)((u)-[:KNOWS]->(v) WHERE u.age < 30 OR u.age > 35 OR v.age < 30)+(b {name: 'Dan'}) RETURN PATH_LENGTH(p) AS n",
        "3",
    ),
    (
        "MATCH ANY (a:Admin)-[e]->(b) RETURN b.name, e IS NULL AS n",
        "Bob, false; Cyd, false; Rome, false",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Person)-[:KNOWS]->+(a) RETURN a.name, PATH_LENGTH(p) AS n",
        "Ada, 2; Bob, 3; Cyd, 2",
    ),
    (
        "MATCH (a:Admin), (b:Person WHERE b.age IS NULL) MATCH p = ANY SHORTEST (a)-[:KNOWS]->*(b) RETURN PATH_LENGTH(p) AS n",
        "2",
    ),
    (
        "MATCH (x:Person) MATCH p = ANY SHORTEST (a:Admin)(()-[:KNOWS]->(v) WHERE v.name <> x.name)+(b {name: 'Dan'}) RETURN x.name, PATH_LENGTH(p) AS n",
        "Ada, 2; Bob, 2",
    ),
    // The whole paths between two nodes are compared, whatever they lead over.
    (
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b)-[:LIVES]->(c) RETURN b.name, c.name",
        "Ada, Rome; Cyd, Oslo",
    ),
    (
        "MATCH (a:Person WHERE a.age > 0), (x {name: 'Bob'}) ORDER BY a.age LIMIT 1 MATCH ANY SHORTEST (a)-[:KNOWS]->*(b WHERE b.name <> x.name)-[:LIVES]->(c) RETURN b.name, c.name",
        "Ada, Rome; Cyd, Oslo",
    ),
    // Where the paths end, a part before may read already.
    (
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b WHERE b.name <> c.name)-[:KNOWS]->(c) RETURN b.name, c.name",
        "Ada, Bob; Ada, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    (
        "MATCH (a:Person WHERE a.age > 0) ORDER BY a.age LIMIT 1 MATCH ANY SHORTEST (a)-[:KNOWS]->*(b)-[:LIVES]->(c) RETURN b.name, c.name",
        "Bob, Rome; Cyd, Oslo",
    ),
    (
        "MATCH SHORTEST 2 (a:Admin)-[:KNOWS]->*(b)-[:LIVES]->(c) RETURN b.name, c.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Cyd, Oslo",
    ),
    (
        "MATCH p = ALL SHORTEST (a:Admin)-[e:KNOWS]->+(b WHERE b.age < 40)-[l:LIVES]->(c) RETURN b.name, e, l, PATH_LENGTH(p) AS n",
        "Bob, [KNOWS(Ada Bob)], LIVES(Bob Rome), 2",
    ),
    (
        "MATCH p = ANY SHORTEST (a {name: 'Bob'})((u)-[:KNOWS]->(v))+(b)<-[:KNOWS]-(a) RETURN b.name, u[0].name AS u, v[0].name AS v, PATH_LENGTH(p) AS n",
        "Cyd, Bob, Cyd, 2",
    ),
    (
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b:Ghost)-[:LIVES]->(c) RETURN c.name",
        "",
    ),
    (
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b:Ghost) RETURN b.name",
        "",
    ),
    (
        "OPTIONAL MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->*(b:City) RETURN PATH_LENGTH(p) AS n",
        "-",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->{1,2}(b) MATCH (c {name: 'Bob'})(()-[:KNOWS]->(v WHERE v.age > 35)){1,2}(d) RETURN count(*) AS n",
        "5",
    ),
    // Aggregates of what is repeated are of each path.
    (
        "MATCH (a:Admin)(()-[:KNOWS]->(v)){1,2}(b) RETURN b.name, SUM(v.age) AS n",
        "Ada, 71; Bob, 25; Cyd, 40; Cyd, 65; Dan, 40",
    ),
    (
        "MATCH (a:Admin)-[k:KNOWS]->{0,2}(b) RETURN b.name, COUNT(k) AS n",
        "Ada, 0; Ada, 2; Bob, 1; Cyd, 1; Cyd, 2; Dan, 2",
    ),
    (
        "MATCH (a:Admin)-[k:KNOWS]->{1,2}(b) RETURN MIN(COUNT(k)) AS least, SUM(SIZE(k)) AS all, COUNT(*) AS paths",
        "1, 8, 5",
    ),
    (
        "MATCH (a:Admin)-[k:KNOWS]->{1,2}(b) WHERE COUNT(k) = 1 RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "OPTIONAL MATCH (a) WHERE EXISTS { MATCH (a)-[]->(b) } RETURN a.name",
        "Ada; Bob; Cyd",
    ),
];

/// Expressions of values alone, and what they are.
const VALUES: &[(&str, &str)] = &[
    ("[1, 2, 3][0]", "1"),
    ("[1, 2, 3][-1]", "3"),
    ("[1, 2, 3][3]", "NULL"),
    ("[1, 2, 3][-4]", "NULL"),
    ("[1][NULL]", "NULL"),
    ("CARDINALITY([1, 2, 3][1..2])", "1"),
    ("[1, 2, 3][1..][0]", "2"),
    ("[1, 2, 3][..-1][-1]", "2"),
    ("CARDINALITY([1, 2, 3][2..1])", "0"),
    ("CARDINALITY([1, 2, 3][-9..9])", "3"),
    ("[1][NULL..2]", "NULL"),
    ("TRIM([1, 2, 3], 1)[-1]", "2"),
    ("CARDINALITY(TRIM([1, 2], 2))", "0"),
    ("TRIM(NULL, 1)", "NULL"),
    ("CHAR_LENGTH(NORMALIZE('e\u{301}'))", "1"),
    ("CHAR_LENGTH(NORMALIZE('\u{e9}', NFD))", "2"),
    ("NORMALIZE('\u{fb01}', NFKC)", "fi"),
    ("CHAR_LENGTH(NORMALIZE('\u{fb03}', NFKD))", "3"),
    ("'e\u{301}' IS NORMALIZED", "false"),
    ("'e\u{301}' IS NFD NORMALIZED", "true"),
    ("'e' IS NOT NORMALIZED", "false"),
    ("trim('  a b  ') || '.'", "a b."),
    ("TRIM(LEADING 'x' FROM 'xxaxx')", "axx"),
    ("TRIM(TRAILING 'x' FROM 'xxaxx')", "xxa"),
    ("TRIM(BOTH 'x' FROM 'xxaxx')", "a"),
    ("TRIM(BOTH NULL FROM 'xxaxx')", "NULL"),
    ("btrim('xyaxx', 'xy')", "a"),
    ("ltrim(' a ')", "a "),
    ("rtrim('xxaxx', 'x')", "xxa"),
    ("left('héllo', 2)", "hé"),
    ("right('héllo', 4)", "éllo"),
    ("right('héllo', 9)", "héllo"),
    ("left('a', NULL)", "NULL"),
    ("lower('ÀB')", "àb"),
    ("char_length('é')", "1"),
    ("byte_length('é')", "2"),
    ("byte_length(X'0102FF')", "3"),
    ("cardinality([1, 2, 3])", "3"),
    ("cardinality(RECORD {a: 1, b: 2})", "2"),
    ("abs(-3)", "3"),
    ("abs(NULL)", "NULL"),
    ("lower(NULL)", "NULL"),
    ("(RECORD {a: 1, b: 2}).b", "2"),
    ("(RECORD {a: 1, b: 2}).c", "NULL"),
    ("floor(2.5)", "2"),
    ("ceil(2.5)", "3"),
    (
        "CAST('2020-01-02' AS DATE) < CAST('2020-01-03' AS DATE)",
        "true",
    ),
    ("CAST(CAST('2020-01-02' AS DATE) AS STRING)", "2020-01-02"),
    (
        "CAST(CAST('2020-03-01' AS DATE) \
          + (CAST('2020-02-29' AS DATE) - CAST('2020-02-28' AS DATE)) AS STRING)",
        "2020-03-02",
    ),
    ("DATE '2026-01-02' < DATE('2026-01-03')", "true"),
    ("CAST(DATE '2026-01-02' AS STRING)", "2026-01-02"),
    (
        "CAST(DATE({year: 2026, month: 1 + 1}) AS STRING)",
        "2026-02-01",
    ),
    ("CAST(DATE(NULL) AS STRING)", "NULL"),
    ("CAST(LOCAL_TIME('12:30') AS STRING)", "12:30:00"),
    (
        "CAST(ZONED_DATETIME('2026-01-02T03:04:05+09:00') AS STRING)",
        "2026-01-02T03:04:05+09:00",
    ),
    (
        "CAST(DATE '2026-01-31' + DURATION 'P1M' AS STRING)",
        "2026-02-28",
    ),
    ("DURATION({days: 1, hours: 2}) = DURATION 'P1DT2H'", "true"),
    (
        "DURATION_BETWEEN(DATE '2026-12-01', DATE '2026-12-28') = DURATION 'P27D'",
        "true",
    ),
    (
        "DURATION_BETWEEN(DATE '2026-12-28', DATE '2026-12-01') = DURATION 'P-27D'",
        "true",
    ),
    (
        "DURATION_BETWEEN(DATE '2024-02-29', DATE '2026-03-01') YEAR TO MONTH = DURATION 'P2Y'",
        "true",
    ),
    ("DURATION_BETWEEN(DATE '2026-12-28', NULL)", "NULL"),
    ("sqrt(CAST(9 AS FLOAT64))", "3"),
    ("exp(CAST(0 AS FLOAT64))", "1"),
    ("ln(CAST(1 AS FLOAT64))", "0"),
    ("log10(CAST(100 AS FLOAT64))", "2"),
    ("log(CAST(2 AS FLOAT64), CAST(8 AS FLOAT64))", "3"),
    ("sin(CAST(0 AS FLOAT64))", "0"),
    ("cos(CAST(0 AS FLOAT64))", "1"),
    ("tan(CAST(0 AS FLOAT64))", "0"),
    ("asin(CAST(0 AS FLOAT64))", "0"),
    ("acos(CAST(1 AS FLOAT64))", "0"),
    ("atan(CAST(0 AS FLOAT64))", "0"),
    ("sinh(CAST(0 AS FLOAT64))", "0"),
    ("cosh(CAST(0 AS FLOAT64))", "1"),
    ("tanh(CAST(0 AS FLOAT64))", "0"),
    ("degrees(radians(CAST(180 AS FLOAT64)))", "180"),
    ("cot(radians(CAST(45 AS FLOAT64))) > 0.99", "true"),
    ("CAST(2.0 AS INT64)", "2"),
    ("mod(7, 4)", "3"),
    ("power(CAST(2 AS FLOAT64), CAST(3 AS FLOAT64))", "8"),
    ("-(2 + 3) * 4 - 6 / 2", "-23"),
    ("nullif(1, 1)", "NULL"),
    ("nullif(1, 2)", "1"),
    ("nullif(NULL, 2)", "NULL"),
    ("coalesce(NULL, 2, 3)", "2"),
    ("TRUE XOR FALSE", "true"),
    ("TRUE XOR TRUE", "false"),
    ("NOT NULL", "NULL"),
    ("(1 = 1) IS TRUE", "true"),
    ("(1 = 2) IS NOT FALSE", "false"),
    ("(NULL = 2) IS UNKNOWN", "true"),
    ("(1 = 2) IS UNKNOWN", "false"),
    ("1 IS NULL", "false"),
    ("NULL IS NOT NULL", "false"),
    ("CAST('a' AS STRING)", "a"),
    (
        "CAST('2020-01-02' AS DATE) < CAST('2020-01-03' AS DATE)",
        "true",
    ),
    ("CAST(CAST('2020-01-02' AS DATE) AS STRING)", "2020-01-02"),
    ("CAST('7' AS INT32) + 1", "8"),
    ("CASE 2 WHEN 1 THEN 'one' WHEN 2 THEN 'two' END", "two"),
    ("CASE 3 WHEN 1 THEN 'one' ELSE 'more' END", "more"),
    ("CASE WHEN 1 = 2 THEN 'one' END", "NULL"),
];

/// Queries that say how their rows are ordered, and their rows.
const ORDERED: &[(&str, &str)] = &[
    (
        "MATCH (n:Person) RETURN n.name ORDER BY n.name DESC",
        "Dan; Cyd; Bob; Ada",
    ),
    (
        "MATCH (n:Person) RETURN n.name ORDER BY n.age LIMIT 2",
        "Bob; Ada",
    ),
    (
        "MATCH (n) RETURN n.name ORDER BY n.name OFFSET 1 LIMIT 2",
        "Bob; Cyd",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, count(*) AS c GROUP BY a.name ORDER BY count(*) DESC, a.name",
        "Ada, 2; Cyd, 2; Bob, 1",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name AS who, count(*) AS c GROUP BY a.name ORDER BY c, who DESC",
        "Bob, 1; Cyd, 2; Ada, 2",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN DISTINCT a.name AS who ORDER BY who LIMIT 2",
        "Ada; Bob",
    ),
];

/// Queries that fail over the values they find, and why.
const FAILING: &[(&str, &str)] = &[
    ("RETURN TRIM([1], 2)", "invalid operand"),
    ("RETURN 'a'[0]", "invalid operand"),
    // In Cypher it is a property.
    (
        "MATCH (a:Admin) LET name = 'name' RETURN a[name]",
        "invalid operand",
    ),
    (
        "CYPHER RETURN properties(1)",
        "only a node or a record has properties",
    ),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c), (b:Person {name: 'Dan'}) RETURN PATH[b, e, c]",
        "invalid operand",
    ),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c) RETURN PATH[a, e, a]",
        "invalid operand",
    ),
    (
        "MATCH (a:Admin) RETURN VALUE { MATCH (a)-[:KNOWS]->(b) RETURN b.name } AS n",
        "more than one row returned by a subquery used as an expression",
    ),
    ("FOR x IN 3 RETURN x", "only a list has entries"),
    ("RETURN any(x IN 3 WHERE x = 3)", "only a list has entries"),
    (
        "MATCH (a:Admin) LET x = a.age RETURN x.name",
        "only a node or a record has properties",
    ),
    (
        "MATCH (a:Admin) LET x = a.age FILTER x IS LABELED Admin RETURN x",
        "only a node or an edge has labels",
    ),
    (
        "MATCH (a:Person) RETURN a.name LIMIT $least",
        "LIMIT must not be negative",
    ),
    (
        "MATCH (a:Person) RETURN a.name OFFSET $least",
        "OFFSET must not be negative",
    ),
    (
        "MATCH (a:Person) RETURN a.name LIMIT $word",
        "LIMIT and OFFSET want a number of rows",
    ),
    // One digit more than a decimal has.
    (
        "RETURN 99999999999999999999999999999999999999M + 1M",
        "value out of range",
    ),
];

/// Queries that are refused, and what for.
const REFUSED: &[(&str, &str)] = &[
    (
        "MATCH (n:Person) RETURN n NEXT RETURN n.name UNION ALL RETURN 'one more'",
        "a set operation after NEXT",
    ),
    ("INSERT (:Person)", "a change"),
    ("MERGE (:Person)", "a change"),
    (
        "START TRANSACTION READ ONLY RETURN 1 AS x",
        "a transaction of several requests",
    ),
    ("RETURN 1 AS x COMMIT", "a transaction of several requests"),
    (
        "MATCH (a)-[:KNOWS]->*(b) RETURN b",
        "a path of any length that may repeat an edge",
    ),
    (
        "MATCH (a) RETURN count(*) AS n, VALUE { RETURN a.name } AS c GROUP BY a.name",
        "a query within an expression",
    ),
    ("USE elsewhere MATCH (a) RETURN a", "USE"),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c AS a } RETURN a.name",
        "a second variable a",
    ),
    (
        "CALL something(1) YIELD x RETURN x",
        "a call of a procedure",
    ),
];

/// Queries in Cypher, and their rows in the order of the text they come to.
const CYPHER: &[(&str, &str)] = &[
    (
        "CYPHER MATCH (a:Person {name: 'Ada'})-->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "CYPHER MATCH (a:Person {name: 'Ada'})--(b) RETURN b.name",
        "Bob; Cyd; Cyd; Rome",
    ),
    (
        "CYPHER MATCH (a:Person)-[:KNOWS|:LIVES]->(b:City) RETURN a.name, b.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
    ),
    (
        "CYPHER MATCH (a {name: 'Ada'})-[:KNOWS*2]->(b) RETURN b.name",
        "Ada; Cyd; Dan",
    ),
    (
        "CYPHER MATCH (a {name: 'Ada'})-[r:KNOWS*1..2]->(b {name: 'Cyd'}) RETURN size(r)",
        "1; 2",
    ),
    (
        "CYPHER MATCH p = shortestPath((a {name: 'Bob'})-[:KNOWS*]->(b {name: 'Dan'})) RETURN length(p), [n IN nodes(p) | n.name]",
        "2, [Bob Cyd Dan]",
    ),
    (
        "CYPHER MATCH p = (a {name: 'Ada'})-[:KNOWS]->({name: 'Cyd'}) RETURN [r IN relationships(p) | type(r)]",
        "[KNOWS]",
    ),
    (
        "CYPHER MATCH (a {name: 'Ada'})-[:LIVES]->(c)<-[:LIVES]-(b) RETURN b.name",
        "Bob",
    ),
    (
        "CYPHER MATCH (a)-[r:LIVES]->(c) MATCH (x)-[r]->(y) RETURN count(*)",
        "3",
    ),
    (
        "CYPHER MATCH (n:Person) WHERE (n)-[:LIVES]->() RETURN n.name",
        "Ada; Bob; Cyd",
    ),
    (
        "CYPHER MATCH (n:Person) WHERE NOT (n)-[:KNOWS]->(:Person) RETURN n.name",
        "Dan",
    ),
    (
        "CYPHER MATCH (n:Person) RETURN n.name, size([(n)-[:KNOWS]->(m) | m.name])",
        "Ada, 2; Bob, 1; Cyd, 2; Dan, 0",
    ),
    (
        "CYPHER MATCH (n:Person) WITH n.name AS name WHERE n.age > 30 RETURN name",
        "Ada; Cyd",
    ),
    (
        "CYPHER MATCH (n:Person) WITH *, n.age + 1 AS next WHERE next > 30 RETURN n.name, next",
        "Ada, 32; Cyd, 41",
    ),
    (
        "CYPHER MATCH (n:Person)-[:KNOWS]->(m) WITH n, count(m) AS c WHERE c > 1 MATCH (n)-[:LIVES]->(t) RETURN n.name, t.name, c",
        "Ada, Rome, 2; Cyd, Oslo, 2",
    ),
    (
        "CYPHER UNWIND [3, 1, 2] AS x WITH x ORDER BY x SKIP 1 LIMIT 1 RETURN x",
        "2",
    ),
    (
        "CYPHER MATCH (n:City) WITH n.name AS name RETURN name UNION MATCH (n:Admin) WITH n.name AS name RETURN name",
        "Ada; Oslo; Rome",
    ),
    (
        "CYPHER MATCH (n:Person) WITH collect(n.age) AS ages RETURN size(ages), ages[0] IN ages",
        "3, true",
    ),
    (
        "CYPHER MATCH (n:Admin) RETURN labels(n), keys(n), properties(n).name, n['na' + 'me']",
        "[Person Admin], [name age], Ada, Ada",
    ),
    (
        "CYPHER MATCH (a {name: 'Bob'})-[r:KNOWS]->(b) RETURN type(r), startNode(r).name, endNode(r).name",
        "KNOWS, Bob, Cyd",
    ),
    (
        "CYPHER MATCH (n) WHERE n:Admin OR n:City RETURN n.name",
        "Ada; Oslo; Rome",
    ),
    (
        "CYPHER RETURN 7 / 2, 7 % 4, 2 ^ 3, -7 / 2",
        "3, 3, Float64(8), -3",
    ),
    (
        "CYPHER RETURN 1 < 2 < 3, 1 < 3 < 2, 1 = '1', 1 < 'a'",
        "true, false, false, -",
    ),
    (
        "CYPHER RETURN [1] + [2] + 3, 'a' + 1, [1, NULL] = [1, 2]",
        "[1 2 3], a1, -",
    ),
    (
        "CYPHER RETURN 2 IN [1, NULL], 1 IN [1, NULL], 1 IN []",
        "-, true, false",
    ),
    (
        "CYPHER RETURN toInteger('12'), toInteger('x'), toString(3), toBoolean('true'), sign(-3)",
        "12, -, 3, true, -1",
    ),
    (
        "CYPHER RETURN [x IN range(1, 4) WHERE x % 2 = 0 | x * x], reduce(s = 0, x IN [1, 2, 3] | s + x)",
        "[4 16], 6",
    ),
    (
        "CYPHER RETURN all(x IN [1, 2] WHERE x > 0), any(x IN [] WHERE x > 0), none(x IN [1] WHERE x > 1), single(x IN [1, 1] WHERE x = 1)",
        "true, false, true, false",
    ),
    (
        "CYPHER RETURN head([1, 2]), last([1, 2]), tail([1, 2]), [1, 2, 3][1..], [1, 2, 3][-1]",
        "1, 2, [2], [2 3], 3",
    ),
    (
        "CYPHER RETURN {a: 1, b: {c: 2}}.b.c, {a: 1}['a'], keys({a: 1})",
        "2, 1, [a]",
    ),
    (
        "CYPHER RETURN CASE 2 WHEN 1 THEN 'a' ELSE 'b' END, coalesce(NULL, 1)",
        "b, 1",
    ),
    (
        "CYPHER MATCH (n:Person) WHERE n.name =~ '(?i)a.*|B' OR n.name =~ 'C' + 'y.' RETURN n.name",
        "Ada; Cyd",
    ),
    (
        "CYPHER RETURN 'ab' =~ 'a', 'a\\nb' =~ 'a.b', 'a\\nb' =~ '(?s)a.b', null =~ 'a'",
        "false, false, true, -",
    ),
    (
        "CYPHER WITH 1 AS second, 2 AS path RETURN second + path",
        "3",
    ),
    (
        "CYPHER WITH date('2026-02-28') AS d RETURN toString(d + duration('P1D')), d.year, d.week, d.dayOfWeek",
        "2026-03-01, 2026, 9, 6",
    ),
    (
        "CYPHER RETURN toString(date.truncate('month', date('2026-02-28'))), duration.inDays(date('2026-02-01'), date('2026-02-28')).days",
        "2026-02-01, 27",
    ),
    (
        "CYPHER RETURN toString(duration({hours: 25})), toString(datetime('2026-01-02T03:04+09:00')), localtime('12:30').minute",
        "P1DT1H, 2026-01-02T03:04:00+09:00, 30",
    ),
    (
        "CYPHER UNWIND [1, 'Ada'] AS x MATCH (n:Person) WHERE n.name = x RETURN n.name",
        "Ada",
    ),
];

/// The graph, and the names of its nodes.
pub(crate) fn people() -> (Held, BTreeMap<u64, &'static str>) {
    let labels = ["Person", "Admin", "City"].map(|label| Named::NodeLabel(name(label)));
    let edges = ["KNOWS", "LIVES"].map(|label| Named::EdgeLabel(name(label)));
    let properties = ["name", "age"].map(|property| Named::Property(name(property)));
    let names: Vec<_> = labels.into_iter().chain(edges).chain(properties).collect();
    let mut nodes = Vec::new();
    for (who, age) in PEOPLE {
        let mut node = Node::default();
        node.labels.push("Person");
        node.labels.extend((who == "Ada").then_some("Admin"));
        let _none = node.properties.insert("name", Value::Text(who.to_owned()));
        node.properties
            .extend(age.map(|age| ("age", Value::Int64(age))));
        nodes.push(node);
    }
    nodes.extend(CITIES.map(|city| Node {
        labels: vec!["City"],
        properties: BTreeMap::from([("name", Value::Text(city.to_owned()))]),
    }));
    let links = EDGES.map(|(from, label, to)| Link { from, label, to });
    let held = Held::new(&names, &nodes, &links);
    let who = PEOPLE.iter().map(|(who, _)| *who).chain(CITIES);
    let known = held
        .nodes()
        .iter()
        .copied()
        .map(GlobalVertexId::to_bits)
        .zip(who);
    let known = known.collect();
    (held, known)
}

/// `value` in few characters, its nodes by their names.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other values are numbers, or shown as they are"
)]
pub(crate) fn shown(value: &Value, known: &BTreeMap<u64, &str>) -> String {
    match value {
        Value::Null => "-".to_owned(),
        Value::Text(text) => text.clone(),
        Value::Bool(is) => is.to_string(),
        Value::List(entries) => {
            let entries: Vec<_> = entries.iter().map(|entry| shown(entry, known)).collect();
            format!("[{}]", entries.join(" "))
        }
        Value::Record(fields) => {
            let field = |wanted: &str| {
                let found = fields.iter().find(|(name, _)| **name == *wanted);
                found.map(|(_, held)| held)
            };
            let who = |id: Option<&Value>| match id {
                Some(Value::Uint64(id)) => known.get(id).copied().unwrap_or("R"),
                other => panic!("no node: {other:?}"),
            };
            if let Some(Value::Text(label)) = field("label") {
                let of = match field("properties") {
                    Some(Value::Record(none)) if none.is_empty() => String::new(),
                    Some(properties) => shown(properties, known),
                    None => panic!("an edge has properties: {fields:?}"),
                };
                format!("{label}({} {}){of}", who(field("from")), who(field("to")))
            } else if let Some(id) = field("id") {
                format!("({})", who(Some(id)))
            } else {
                let fields = fields.iter();
                let fields = fields.map(|(name, held)| format!("{name}: {}", shown(held, known)));
                format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
            }
        }
        other => other
            .as_i128()
            .map_or_else(|| format!("{other:?}"), |number| number.to_string()),
    }
}

/// A way to ask a graph a query.
type Ask = fn(&Held, &str, &BTreeMap<String, Value>) -> Result<Answer, Failed>;

/// Checks that `ask` answers each query as it is written.
fn check(ask: Ask) {
    let (held, known) = people();
    let parameters = BTreeMap::from([
        ("least".to_owned(), Value::Int64(31)),
        ("nothing".to_owned(), Value::Null),
    ]);
    let mut wrong = Vec::new();
    let sorted = ANSWERS.iter().chain(CYPHER).map(|asked| (asked, true));
    for ((text, wanted), is_sorted) in sorted.chain(ORDERED.iter().map(|asked| (asked, false))) {
        let answer = match ask(&held, text, &parameters) {
            Ok(answer) => answer,
            Err(error) => {
                wrong.push(format!("{text}\n  failed: {error}"));
                continue;
            }
        };
        let rows = answer.rows().iter().map(|row| {
            let row: Vec<_> = row.iter().map(|value| shown(value, &known)).collect();
            row.join(", ")
        });
        let mut rows: Vec<_> = rows.collect();
        if is_sorted {
            rows.sort();
        }
        let rows = rows.join("; ");
        if rows != *wanted {
            wrong.push(format!("{text}\n  wanted: {wanted}\n  found:  {rows}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn queries_are_answered_as_written() {
    check(Held::gql);
}

#[test]
fn two_shards_answer_queries_as_written() {
    check(Held::spread);
}

#[test]
fn a_row_goes_to_a_shard_only_for_what_the_last_one_lacks() {
    let label = Named::NodeLabel(name("N"));
    let names = [label, Named::EdgeLabel(name("R"))];
    let node = Node {
        labels: vec!["N"],
        properties: BTreeMap::new(),
    };
    // Every second node is on the same shard.
    for (step, trips) in [(2, 1), (1, 3)] {
        let links = [0, 1, 2].map(|at| Link {
            from: at * step,
            label: "R",
            to: (at + 1) * step,
        });
        let held = Held::new(&names, &vec![node.clone(); 7], &links);
        let text = "MATCH (a)-[:R]->(b)-[:R]->(c)-[:R]->(d) RETURN count(*) AS n";
        let first = held.nodes()[0].to_bits();
        let text = text.replace("RETURN", &format!("WHERE ELEMENT_ID(a) = {first} RETURN"));
        let answer = held.spread(&text, &BTreeMap::new()).unwrap();
        assert_eq!(answer.rows(), [[Value::Int64(1)]]);
        assert_eq!(held.trips(), trips, "{step} apart");
    }
}

/// Nodes on two shards, every second on the same, with edges between those
/// that `links` say.
fn on_two_shards(count: usize, links: &[(usize, usize)]) -> Held {
    let names = [Named::NodeLabel(name("N")), Named::EdgeLabel(name("R"))];
    let node = Node {
        labels: vec!["N"],
        properties: BTreeMap::new(),
    };
    let links = links.iter().map(|(from, to)| Link {
        from: *from,
        label: "R",
        to: *to,
    });
    Held::new(&names, &vec![node; count], &links.collect::<Vec<_>>()).patient()
}

#[test]
fn a_shard_is_told_where_a_circle_closes_that_began_on_another() {
    // From the first node to another, on the other shard, and from there, or
    // from the next there, to very many, of which two lead back.
    let links = |hub| {
        let fan = (4..44).map(move |to| (hub, to));
        let back = [(4, 0), (5, 0)];
        let links = [(0, 1), (1, 3)].into_iter().chain(back).chain(fan);
        links.filter(move |link| hub == 3 || *link != (1, 3))
    };
    let circle = "MATCH (a)-[:R]->(b)-[:R]->(c)-[:R]->(a)";
    let turned = "MATCH (a)-[:R]->(b)-[:R]->(c), (a)<-[:R]-(c)";
    let long = "MATCH (a)-[:R]->(b)-[:R]->(c)-[:R]->(d)-[:R]->(a)";
    for (pattern, hub) in [(circle, 1), (turned, 1), (long, 3)] {
        let links: Vec<_> = links(hub).collect();
        let held = on_two_shards(44, &links);
        let first = held.nodes()[0].to_bits();
        let text = format!("{pattern} WHERE ELEMENT_ID(a) = {first} RETURN count(*) AS n");
        let answer = held.spread(&text, &BTreeMap::new()).unwrap();
        assert_eq!(answer.rows(), [[Value::Int64(2)]], "{text}");
        // The first, the one after it, and the end that is not where that is.
        assert_eq!(held.sent(), 3, "{text}");
    }
}

#[test]
fn a_row_goes_to_the_shard_that_has_its_properties() {
    let (held, _known) = people();
    let text = "MATCH (p) WHERE p.age > 200 RETURN count(*) AS n";
    let answer = held.spread(text, &BTreeMap::new()).unwrap();
    assert_eq!(answer.rows(), [[Value::Int64(0)]]);
    assert!(held.trips() >= 2, "both shards say");
}

#[test]
fn what_many_rows_are_put_together_of_is_read_where_it_is() {
    for text in [
        "MATCH (a)-[:KNOWS]->(b) RETURN sum(a.age + b.age) AS sum",
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, max(b.age) AS most GROUP BY a.name ORDER BY a.name",
        "MATCH (a:Person) RETURN a.name",
        "MATCH (a) RETURN a ORDER BY a.name NEXT MATCH (a)-[:KNOWS]->(b) RETURN b.name",
        "MATCH (a)-[:KNOWS]->(b) RETURN DISTINCT b.name",
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name ORDER BY a.name DESC, b.age LIMIT 2",
        "MATCH (a)-[:KNOWS]->(b) WHERE a.age > b.age AND b.name < a.name RETURN count(*) AS n",
        "MATCH (a)-[:KNOWS]->(b) RETURN a, b NEXT RETURN sum(a.age + b.age) AS sum",
        "MATCH (a:Person) MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c) RETURN a.name, c.name",
        "MATCH (a:Person) RETURN a.name AS name UNION MATCH (a)-[:KNOWS]->(b) RETURN b.name AS name",
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(d) RETURN d.name, count(*) AS n, sum(c.age) AS sum GROUP BY d.name",
        "MATCH (a)-[:KNOWS]->(b) RETURN b NEXT MATCH (b)-[:KNOWS]->(c) RETURN count(*) AS n",
        "MATCH (a)-[:KNOWS]->(b) OPTIONAL MATCH (b)-[:KNOWS]->(c) RETURN DISTINCT c.name",
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name || b.name AS both NEXT RETURN count(DISTINCT both) AS n",
    ] {
        let (held, _known) = people();
        let answer = held.spread(text, &BTreeMap::new()).unwrap();
        let (whole, _) = people();
        let whole = whole.gql(text, &BTreeMap::new()).unwrap();
        let [answer, whole] = [&answer, &whole].map(|answer| {
            let mut rows: Vec<_> = answer.rows().iter().map(|row| format!("{row:?}")).collect();
            let last = text.rsplit("NEXT").next().unwrap();
            if !last.contains("ORDER BY") {
                rows.sort();
            }
            rows
        });
        assert_eq!(answer, whole, "{text}");
        assert_eq!(held.fetched(), 0, "{text}");
    }
}

#[test]
fn paths_that_meet_go_on_as_one() {
    const WIDE: usize = 6;
    const LONG: usize = 13;
    let names = [Named::NodeLabel(name("N")), Named::EdgeLabel(name("R"))];
    let node = Node {
        labels: vec!["N"],
        properties: BTreeMap::new(),
    };
    // Each node of a layer leads to each of the next, on both shards.
    let links = (1..LONG).flat_map(|layer| {
        let next = layer * WIDE;
        let pairs =
            (next - WIDE..next).flat_map(move |from| (next..next + WIDE).map(move |to| (from, to)));
        pairs.map(|(from, to)| Link {
            from,
            label: "R",
            to,
        })
    });
    let links: Vec<_> = links.collect();
    // Six hops make just more paths than a query may hold rows: were the
    // bound broken, a list of the paths of nine would take all the memory
    // there is before the test could fail.
    let listed = [(2, true), (6, false)];
    for (hops, paths) in [
        (2, 11 * 6_i64.pow(3)),
        (6, 7 * 6_i64.pow(7)),
        (9, 4 * 6_i64.pow(10)),
    ] {
        let path = "-[:R]->()".repeat(hops);
        let held = Held::new(&names, &vec![node.clone(); LONG * WIDE], &links);
        let text = format!("MATCH (:N){path} RETURN count(*) AS n");
        let answer = held.spread(&text, &BTreeMap::new());
        assert_eq!(answer.unwrap().rows(), [[Value::Int64(paths)]]);
        assert!(held.trips() < links.len() * hops, "{}", held.trips());
        // A list would hold them all.
        if let Some((_, fits)) = listed.iter().find(|(at, _)| *at == hops) {
            let list = format!("MATCH (:N){path} RETURN collect_list(1) AS list");
            assert_eq!(held.spread(&list, &BTreeMap::new()).is_ok(), *fits);
        }
        let path = path.trim_end_matches("()");
        let distinct = format!("MATCH (:N){path}(b) RETURN DISTINCT ELEMENT_ID(b) AS b");
        let ends = held.spread(&distinct, &BTreeMap::new()).unwrap();
        assert_eq!(ends.rows().len(), (LONG - hops) * WIDE);
    }
}

#[test]
fn what_is_only_counted_is_not_looked_at_one_by_one() {
    let (held, _) = people();
    let count = |text: &str| {
        let answer = held.gql(text, &BTreeMap::new()).unwrap();
        assert_eq!(answer.rows().len(), 1, "{text}");
        answer.rows()[0][0].clone()
    };
    assert_eq!(count("MATCH (n) RETURN count(*) AS n"), Value::Int64(6));
    let of_label = "MATCH (n:Person) RETURN count(n) AS n";
    assert_eq!(count(of_label), Value::Int64(4));
    assert_eq!(held.scans(), 0, "none is listed");
    let edges = "MATCH ()-[:KNOWS]->() RETURN count(*) AS n";
    assert_eq!(count(edges), Value::Int64(5));
    assert_eq!(held.ends(), 0, "nor any edge");
}

/// Whatever it leads to is found from where it starts.
#[test]
fn a_shortest_path_to_any_node_lists_none() {
    for text in [
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b) RETURN b.name",
        "MATCH ANY SHORTEST (a:Admin)-[:KNOWS]->*(b:Person) RETURN b.name",
    ] {
        let (held, _) = people();
        let _answer = held.gql(text, &BTreeMap::new()).unwrap();
        assert_eq!(held.scans(), 1, "{text}: where it starts");
    }
}

#[test]
fn no_more_rows_go_out_than_are_wanted() {
    let names = [Named::NodeLabel(name("N")), Named::Property(name("x"))];
    let node = Node {
        labels: vec!["N"],
        properties: BTreeMap::from([("x", Value::Int64(1))]),
    };
    let trips = |rest: &str| {
        let held = Held::new(&names, &vec![node.clone(); 5000], &[]);
        let text = format!("MATCH (n) WHERE n.x > 0 RETURN n.x AS x {rest}");
        let answer = held.spread(&text, &BTreeMap::new()).unwrap();
        (answer.rows().len(), held.trips())
    };
    let (all, trips_of_all) = trips("");
    let (few, trips_of_few) = trips("LIMIT 2");
    assert_eq!([all, few], [5000, 2]);
    assert!(
        trips_of_few * 4 < trips_of_all,
        "{trips_of_few} of {trips_of_all}"
    );
    assert_eq!(trips("LIMIT 0").0, 0);
}

#[test]
fn rows_that_no_shard_takes_on_are_not_sent_for_good() {
    let (held, _known) = people();
    let text = "MATCH (p) WHERE p.age > 200 RETURN count(*) AS n";
    let answer = held.idle().spread(text, &BTreeMap::new());
    assert!(
        matches!(answer, Err(Failed::Broken(Broken::Lost))),
        "{answer:?}"
    );
}

#[test]
fn expressions_are_computed_as_written() {
    let (held, _known) = people();
    let mut wrong = Vec::new();
    for (text, wanted) in VALUES {
        let query = format!("RETURN {text} AS value");
        let found = match held.gql(&query, &BTreeMap::new()) {
            Ok(answer) => answer.rows()[0][0].to_string(),
            Err(error) => error.to_string(),
        };
        if found != *wanted {
            wrong.push(format!("{text}\n  wanted: {wanted}\n  found:  {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What goes before an expression and after it, which is `true` or `1` as
/// often as they are put around it.
const AROUND: &[(&str, &str, &str)] = &[
    ("1", "", " + 0"),
    ("1", "-(-(", "))"),
    ("1", "ABS(", ")"),
    ("1", "CAST(", " AS INT64)"),
    ("1", "COALESCE(NULL, ", ")"),
    ("1", "CASE WHEN true THEN ", " END"),
    ("1", "CASE 1 WHEN 1 THEN ", " END"),
    ("1", "{x: ", "}.x"),
    ("true", "NOT NOT ", ""),
    ("true", "", " IS TRUE"),
    ("true", "true AND ", ""),
    ("true", "(", " OR false)"),
    ("true", "(", " IN [true])"),
    ("true", "(", " IS NOT NULL)"),
];

#[test]
fn the_time_and_the_user_are_given() {
    let (held, _known) = people();
    // 2026-01-02 23:30:00.5 where it is told, two hours ahead of UTC.
    let now = Value::ZonedDateTime(1_767_389_400, 500_000_000, 7200);
    let ann = Value::Text("ann".to_owned());
    let given = [(NOW.to_owned(), now), (USER.to_owned(), ann)];
    let given = BTreeMap::from(given);
    for (asked, said) in [
        ("CURRENT_TIMESTAMP", "2026-01-02T23:30:00.5+02:00"),
        ("LOCAL_TIMESTAMP", "2026-01-02T23:30:00.5"),
        ("CURRENT_DATE", "2026-01-02"),
        ("CURRENT_TIME", "23:30:00.5+02:00"),
        ("LOCAL_TIME", "23:30:00.5"),
        ("DATE()", "2026-01-02"),
        ("LOCAL_TIME()", "23:30:00.5"),
        ("ZONED_TIME()", "23:30:00.5+02:00"),
        ("LOCAL_DATETIME()", "2026-01-02T23:30:00.5"),
        ("ZONED_DATETIME()", "2026-01-02T23:30:00.5+02:00"),
        ("SESSION_USER", "ann"),
    ] {
        let answer = held
            .gql(&format!("RETURN {asked} AS value"), &given)
            .unwrap();
        assert_eq!(answer.rows()[0][0].to_string(), said, "{asked}");
    }
    let month = held.gql("CYPHER RETURN date.truncate('month') AS value", &given);
    assert_eq!(month.unwrap().rows()[0][0].to_string(), "2026-01-01");
    for (text, asks) in [
        ("CYPHER RETURN date.truncate('month') AS a", true),
        ("RETURN current_Date AS a", true),
        ("RETURN 1 AS now", false),
        ("RETURN DATE() AS a", true),
        ("SELECT now()", true),
        ("SELECT clock_timestamp()", true),
        ("RETURN 1 AS a", false),
        ("INSERT (:Person)", true),
    ] {
        let parsed = Parsed::of(&Text::gql(text)).unwrap();
        let none = BTreeMap::new();
        let timed = parsed.timed(&none, || Duration::from_millis(1_500));
        let moment = Value::ZonedDateTime(1, 500_000_000, 0);
        assert_eq!(timed.get(NOW), asks.then_some(&moment), "{text}");
    }
    let ago = Parsed::of(&Text::sql("SELECT Age(at) FROM post")).unwrap();
    let none = BTreeMap::new();
    let timed = ago.timed(&none, || Duration::from_secs(1));
    assert!(
        timed.contains_key(NOW),
        "how long ago is by what time it is"
    );
    assert!(Text::sql("SELECT Version()").may_ask_the_session());
    assert!(!Text::sql("SELECT now()").may_ask_the_session());
}

/// Half of what a thread that serves queries has: the rest is for what goes
/// before a query is asked.
const STACK: usize = 1 << 20;

#[test]
fn as_much_as_is_read_is_computed() {
    let asked = thread::Builder::new().stack_size(STACK).spawn(|| {
        let (held, _known) = people();
        for around in AROUND {
            nest(&held, *around);
        }
    });
    asked.unwrap().join().unwrap();
}

/// Asks `held` for more and more of what goes `before` and `after` around
/// `inner`, until it is told that this is too much.
fn nest(held: &Held, (inner, before, after): (&str, &str, &str)) {
    let mut most = 0;
    for times in [4, 8, 16, 31, 60, 90, 126, 5000] {
        let text = format!("{}{inner}{}", before.repeat(times), after.repeat(times));
        match held.gql(&format!("RETURN {text} AS value"), &BTreeMap::new()) {
            Ok(answer) => {
                assert_eq!(answer.rows()[0][0].to_string(), *inner, "{text}");
                most = times;
            }
            Err(error) => {
                assert!(error.to_string().contains("nest"), "{text}: {error}");
            }
        }
    }
    assert!(most >= 4, "{before}{inner}{after}");
}

#[test]
fn columns_are_named_as_the_query_says() {
    let (held, _known) = people();
    let text = "MATCH (n:Admin) RETURN n.name, n.age AS age";
    let answer = held.gql(text, &BTreeMap::new()).unwrap();
    let names: Vec<_> = answer.columns().iter().map(ResultColumn::name).collect();
    assert_eq!(names, ["n.name", "age"]);
}

#[test]
fn a_query_that_cannot_go_on_says_why() {
    let (held, _known) = people();
    let parameters = BTreeMap::from([
        ("least".to_owned(), Value::Int64(-1)),
        ("word".to_owned(), Value::Text("a".to_owned())),
    ]);
    for (text, why) in FAILING {
        let ways: [Ask; 2] = [Held::gql, Held::spread];
        for ask in ways {
            let said = ask(&held, text, &parameters).map_err(|error| error.to_string());
            assert_eq!(said, Err((*why).to_owned()), "{text}");
        }
    }
}

#[test]
fn what_is_not_supported_is_refused() {
    let (held, _known) = people();
    for (text, what) in REFUSED {
        let answer = held.gql(text, &BTreeMap::new());
        let refused = match &answer {
            Err(Failed::Unfit(Unfit::Refused(Refused::Unsupported(refused)))) => refused,
            other => panic!("{text}: {other:?}"),
        };
        assert_eq!(refused, what, "{text}");
    }
    let answer = held.gql("RETURN $x AS x", &BTreeMap::new());
    assert!(
        matches!(
            answer,
            Err(Failed::Unfit(Unfit::Refused(Refused::Parameter(_))))
        ),
        "a parameter that has no value: {answer:?}"
    );
}

#[test]
fn what_an_older_catalog_has_no_name_for_is_shown_by_its_number() {
    let (held, _known) = people();
    let old = Catalog::default();
    let query = Parsed::gql("MATCH (n)-[e {}]->() RETURN n, e LIMIT 1").unwrap();
    let query = Query::new(&query, &old, &BTreeMap::new()).unwrap();
    assert_eq!(query.unknown(), [""; 0]);
    let answered = held.shown_by(&old, &query).unwrap();
    let Answered::Numbered(answer) = answered else {
        panic!("it has no names: {answered:?}")
    };
    let row = answer.rows()[0].iter().map(ToString::to_string);
    let row = row.collect::<Vec<_>>().join(" ");
    assert!(row.contains("#32768"), "{row}");
}

#[test]
fn a_query_holds_while_its_edges_go_by_the_same_numbers() {
    let knows = || Named::EdgeLabel("KNOWS".parse().unwrap());
    let catalog = Catalog::default().learn(&[knows()]).unwrap();
    let query = Parsed::gql("MATCH ()-[:KNOWS]->() RETURN 1 AS one").unwrap();
    let query = Query::new(&query, &catalog, &BTreeMap::new()).unwrap();
    let more = Named::EdgeLabel("LIKES".parse().unwrap());
    let newer = catalog.learn(std::slice::from_ref(&more)).unwrap();
    assert!(query.holds_by(&newer));
    let other = Catalog::default().learn(&[more]).unwrap();
    let other = other.learn(&[knows()]).unwrap();
    assert!(!query.holds_by(&other), "it is another edge there");
}

#[test]
fn a_query_says_which_names_the_catalog_lacks() {
    let query = Parsed::gql("MATCH (n:Ghost)-[:HAUNTS]->() RETURN n.since").unwrap();
    let query = Query::new(&query, &Catalog::default(), &BTreeMap::new()).unwrap();
    let mut unknown = query.unknown().to_vec();
    unknown.sort();
    unknown.dedup();
    assert_eq!(unknown, ["Ghost", "HAUNTS", "since"]);
}
