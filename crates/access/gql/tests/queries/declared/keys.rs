//! Tables with keys and indexes of more than one column.

use std::collections::BTreeMap;

use oleaph_gql::{Direction, Nulls, Value};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use crate::graph::asked::Asked;

const LINE: &str = "CREATE TABLE line (book INTEGER, nth INTEGER, says TEXT, \
                    PRIMARY KEY (book, nth), UNIQUE (says, nth))";

fn numbers(rows: &[Vec<Value>]) -> Vec<i128> {
    rows.iter().map(|row| row[0].as_i128().unwrap()).collect()
}

/// The names of the indexes of `asked`.
fn named(asked: &Asked) -> Vec<String> {
    let indexes = asked.held().catalog().each_index();
    let names = indexes.map(|(_, index)| index.name().as_str().to_owned());
    names.collect()
}

#[test]
fn rows_may_share_a_part_of_a_key_but_not_all_of_it() {
    let mut asked = Asked::default();
    asked.does(LINE);
    asked.changes("INSERT INTO line VALUES (1, 1, 'a'), (1, 2, 'a'), (2, 1, 'b')");
    asked.change_fails("INSERT INTO line VALUES (1, 2, 'c')", "only one may");
    asked.change_fails("INSERT INTO line VALUES (3, 1, 'b')", "only one may");
    asked.change_fails("INSERT INTO line VALUES (NULL, 1, 'c')", "may not be null");
    asked.change_fails("UPDATE line SET nth = 1 WHERE nth = 2", "only one may");
    asked.gql_fails(
        "INSERT (:line {book: 2, nth: 1, says: 'c'})",
        "only one may",
    );
    // What is not known is the same as nothing.
    asked.changes("INSERT INTO line VALUES (4, 4, NULL), (5, 4, NULL)");
    asked.changes("UPDATE line SET book = 3 WHERE says = 'b'");
    asked.changes("INSERT INTO line VALUES (2, 1, 'c')");
    let books = asked.sql("SELECT book FROM line WHERE nth = 1 ORDER BY book");
    assert_eq!(numbers(&books), [1, 2, 3]);
    asked.changes("DELETE FROM line WHERE book = 1");
    asked.changes("INSERT INTO line VALUES (1, 2, 'a')");
}

#[test]
fn a_null_may_be_the_same_as_another() {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE seat (id INTEGER PRIMARY KEY, room INTEGER, nth INTEGER, \
         UNIQUE NULLS NOT DISTINCT (room, nth))",
    );
    asked.changes("INSERT INTO seat VALUES (1, 1, 1), (2, 1, NULL), (3, NULL, 1), (4, NULL, NULL)");
    for taken in ["1, 1", "1, NULL", "NULL, 1", "NULL, NULL"] {
        let insert = format!("INSERT INTO seat VALUES (9, {taken})");
        asked.change_fails(&insert, "only one may");
    }
    asked.change_fails(
        "INSERT INTO seat VALUES (8, 2, NULL), (9, 2, NULL)",
        "only one may",
    );
    asked.change_fails("UPDATE seat SET room = NULL WHERE id = 1", "only one may");
    asked.changes("DELETE FROM seat WHERE id = 3");
    asked.changes("UPDATE seat SET room = NULL WHERE id = 1");
    // An index has what it is asked for, and no more.
    for (wanted, ids) in [
        ("room = 1", vec![2]),
        ("room < 5", vec![2]),
        ("room IS NULL", vec![1, 4]),
        ("room IS NULL AND nth IS NULL", vec![4]),
    ] {
        let found = asked.sql(&format!("SELECT id FROM seat WHERE {wanted} ORDER BY id"));
        assert_eq!(numbers(&found), ids, "{wanted}");
    }
    let met = asked.returned(
        "INSERT INTO seat VALUES (9, 1, 7), (8, 1, 7) ON CONFLICT (room, nth) DO NOTHING \
         RETURNING id",
    );
    assert_eq!(numbers(&met), [9]);
    // It does not look for a row by what it does not have.
    asked.change_fails(
        "INSERT INTO seat VALUES (10, 1, NULL) ON CONFLICT (room, nth) DO NOTHING",
        "only one may",
    );
}

#[test]
fn a_row_meets_another_by_all_of_a_key() {
    let mut asked = Asked::default();
    asked.does(LINE);
    asked.changes("INSERT INTO line VALUES (1, 1, 'a'), (1, 2, 'a')");
    // By one key, by the other, by one of a row beside it, and by none.
    let kept = asked.returned(
        "INSERT INTO line VALUES (1, 1, 'x'), (9, 1, 'a'), (3, 1, 'c'), (3, 1, 'd'), (1, 3, 'a') \
         ON CONFLICT DO NOTHING RETURNING book, nth",
    );
    assert_eq!(numbers(&kept), [3, 1]);
    let met = asked.returned(
        "INSERT INTO line VALUES (1, 2, 'b'), (2, 2, 'e') ON CONFLICT (nth, book) \
         DO UPDATE SET says = excluded.says RETURNING book",
    );
    assert_eq!(numbers(&met), [1, 2]);
    let says = asked.sql("SELECT says FROM line WHERE book = 1 AND nth = 2");
    assert_eq!(says, [[Value::Text("b".to_owned())]]);
    // One that meets a row by another key than it goes by may not be added.
    asked.change_fails(
        "INSERT INTO line VALUES (7, 2, 'b') ON CONFLICT (book, nth) DO NOTHING",
        "only one may",
    );
    // What is not known is met by nothing.
    asked.changes("INSERT INTO line VALUES (4, 4, NULL)");
    asked.changes("INSERT INTO line VALUES (5, 4, NULL) ON CONFLICT (says, nth) DO NOTHING");
    asked.changes("INSERT INTO line (book, nth) VALUES (6, 4) ON CONFLICT (says, nth) DO NOTHING");
    let books = asked.sql("SELECT book FROM line WHERE nth = 4 ORDER BY book");
    assert_eq!(numbers(&books), [4, 5, 6]);
    asked.change_fails(
        "INSERT INTO line VALUES (1, 1, 'a') ON CONFLICT (book) DO NOTHING",
        "no unique constraint on (book) of line",
    );
}

#[test]
fn a_key_that_all_rows_have_settles_the_other_columns() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE t (k INTEGER PRIMARY KEY, u INTEGER UNIQUE, v INTEGER)");
    asked.changes("INSERT INTO t VALUES (1, 1, 7), (2, NULL, 8)");
    asked.agrees(&[(
        "SELECT v, count(*) FROM t GROUP BY k ORDER BY k",
        "7 | 1 ; 8 | 1",
    )]);
    asked.change_fails("SELECT v, count(*) FROM t GROUP BY u", "GROUP BY");
}

#[test]
fn a_key_is_called_as_said_or_after_its_columns() {
    let mut asked = Asked::default();
    asked.does(LINE);
    assert_eq!(named(&asked), ["line_pkey", "line_says_nth_key"]);
    asked.does("CREATE INDEX ON line (nth, book)");
    asked.does("CREATE INDEX ON line (nth, book DESC, says)");
    asked.does("CREATE INDEX ON line (nth)");
    asked.does("CREATE UNIQUE INDEX one ON line (says, book)");
    let made = [
        "line_nth_book_idx",
        "line_nth_book_says_idx",
        "line_nth_idx",
        "one",
    ];
    assert_eq!(named(&asked)[2..], made);
    asked.does(
        "CREATE TABLE page (a INTEGER CONSTRAINT mine PRIMARY KEY, b INTEGER, \
                CONSTRAINT \"its Own\" UNIQUE (b, a))",
    );
    assert_eq!(named(&asked)[6..], ["mine", "its Own"]);
    asked.sql_fails("CREATE TABLE leaf (a INTEGER CONSTRAINT one UNIQUE)", "one");
    asked.does("CREATE TABLE leaf (a INTEGER, b INTEGER)");
    asked.sql_fails("CREATE INDEX one ON leaf (a, b)", "one");
    asked.does("CREATE INDEX IF NOT EXISTS one ON leaf (a, b)");
    asked.sql_fails("CREATE INDEX ON leaf (c)", "no column called c");
    asked.sql_fails("CREATE INDEX ON leaf (a, a)", "twice");
}

#[test]
fn a_name_that_something_else_has_is_not_given_again() {
    let after = |taking: &str, more: &str| {
        let mut asked = Asked::default();
        asked.does("CREATE TABLE a (x INTEGER, y INTEGER)");
        asked.does("CREATE TABLE b (x INTEGER)");
        asked.does(taking);
        asked.does(more);
        named(&asked)
    };
    for taking in [
        "CREATE UNIQUE INDEX a_x_key ON b (x)",
        "CREATE UNIQUE INDEX a_x_key ON a (y)",
        "CREATE INDEX a_x_key ON a (x)",
    ] {
        let names = after(taking, "ALTER TABLE a ADD UNIQUE (x)");
        assert_eq!(names, ["a_x_key", "a_x_key1"], "{taking}");
    }
    let within = "CREATE TABLE c (x INTEGER, y INTEGER, \
                  CONSTRAINT c_x_key UNIQUE (y), UNIQUE (x))";
    let both = after("CREATE INDEX a_y_idx ON a (y)", within);
    assert_eq!(both, ["a_y_idx", "c_x_key", "c_x_key1"]);
    for taking in [
        "CREATE INDEX a_x_idx ON b (x)",
        "CREATE INDEX a_x_idx ON a (y)",
        "CREATE UNIQUE INDEX a_x_idx ON a (x)",
    ] {
        let names = after(taking, "CREATE INDEX ON a (x)");
        assert_eq!(names, ["a_x_idx", "a_x_idx1"], "{taking}");
    }
}

#[test]
fn an_index_is_to_be_read_as_was_said() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE a (x INTEGER, y INTEGER, z INTEGER)");
    asked.does("CREATE INDEX ON a (x, y DESC, z DESC NULLS LAST)");
    let ways: Vec<_> = asked
        .held()
        .catalog()
        .each_index()
        .flat_map(|(_, index)| index.by().sorted().to_vec())
        .map(|sorted| (sorted.direction, sorted.nulls))
        .collect();
    let said = [
        (Direction::Ascending, Nulls::Last),
        (Direction::Descending, Nulls::First),
        (Direction::Descending, Nulls::Last),
    ];
    assert_eq!(ways, said);
}

#[test]
fn a_key_comes_and_goes() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE page (a INTEGER NOT NULL, b INTEGER NOT NULL, c INTEGER)");
    asked.changes("INSERT INTO page VALUES (1, 1, 1), (1, 2, 1), (1, 2, 2)");
    asked.sql_fails("ALTER TABLE page ADD UNIQUE (a, b)", "only one may");
    asked.sql_fails("ALTER TABLE page ADD PRIMARY KEY (a, c)", "only one may");
    asked.changes("DELETE FROM page WHERE c = 2");
    asked.does("ALTER TABLE page ADD CONSTRAINT pair UNIQUE (a, b)");
    asked.change_fails("INSERT INTO page VALUES (1, 2, 3)", "only one may");
    asked.sql_fails("ALTER TABLE page ADD CONSTRAINT pair UNIQUE (b)", "pair");
    asked.sql_fails("DROP INDEX pair", "table page");
    asked.does("ALTER TABLE page ADD PRIMARY KEY (b, a)");
    asked.sql_fails("ALTER TABLE page ADD PRIMARY KEY (a)", "key");
    asked.does("CREATE INDEX pairs ON page (a, b)");
    asked.does("ALTER TABLE page DROP CONSTRAINT pair");
    asked.sql_fails("ALTER TABLE page DROP CONSTRAINT pair", "pair");
    asked.does("ALTER TABLE page DROP CONSTRAINT IF EXISTS pair");
    asked.change_fails("INSERT INTO page VALUES (1, 2, 3)", "only one may");
    asked.does("ALTER TABLE page DROP CONSTRAINT page_pkey");
    asked.changes("INSERT INTO page VALUES (1, 2, 3)");
    // It took no other index with it.
    asked.does("DROP INDEX pairs");
    asked.sql_fails("DROP INDEX pairs", "pairs");
    asked.does("DROP INDEX IF EXISTS pairs");
}

#[test]
fn a_column_takes_the_keys_with_it_that_it_is_of() {
    let mut asked = Asked::default();
    asked.does(LINE);
    asked.does("ALTER TABLE line ADD COLUMN more INTEGER UNIQUE");
    asked.changes("INSERT INTO line VALUES (1, 1, 'a', 1)");
    asked.change_fails("INSERT INTO line VALUES (2, 2, 'b', 1)", "only one may");
    asked.does("ALTER TABLE line DROP COLUMN says");
    let keys = asked.held().catalog().standing();
    let keys = keys.flat_map(|(_, table)| table.keys());
    let keys: Vec<_> = keys.map(|key| key.name().as_str()).collect();
    assert_eq!(keys, ["line_pkey", "line_more_key"]);
}

#[test]
fn a_query_reads_no_more_of_an_index_than_its_columns_say() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE happened (kind TEXT, at INTEGER, what INTEGER)");
    asked.does("CREATE INDEX ON happened (kind, at, what)");
    for kind in ["'a'", "'b'", "NULL"] {
        for at in 0..30 {
            asked.changes(&format!(
                "INSERT INTO happened VALUES ({kind}, {at}, {})",
                at % 7
            ));
        }
    }
    for (text, wanted, entries) in [
        ("kind = 'a' AND at = 8", vec![8], 1),
        ("kind = 'a' AND at = 8 AND what = 1", vec![8], 1),
        ("kind = 'a' AND at = 8 AND what = 2", vec![], 0),
        ("kind = 'a' AND at > 27", vec![28, 29], 2),
        ("at > 27 AND kind = 'b'", vec![28, 29], 2),
        ("kind = 'a' AND at >= 3 AND at < 5", vec![3, 4], 2),
    ] {
        let text = format!("SELECT at FROM happened WHERE {text} ORDER BY at");
        let before = asked.held().looked_at();
        let answer = asked.held().sql(&text, &BTreeMap::new()).unwrap();
        assert_eq!(numbers(answer[0].rows()), wanted, "{text}");
        let after = asked.held().looked_at();
        assert_eq!(after - before, 2 * entries, "{text}, asked in two ways");
    }
    let last = "SELECT at FROM happened WHERE kind = 'b' ORDER BY at DESC LIMIT 3";
    assert_eq!(numbers(&asked.sql(last)), [29, 28, 27]);
}

//= docs/tables.md#indexes
//# an index that starts with `src` or `dst` keeps the edges of each node in
//# order
#[test]
fn the_edges_of_a_node_have_an_index_of_their_own() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE p (id INTEGER PRIMARY KEY)");
    asked.does("CREATE EDGE TABLE likes (FROM p TO p, kind INTEGER, at INTEGER)");
    asked.does("CREATE INDEX ON likes (src, kind, at DESC)");
    asked.does("CREATE UNIQUE INDEX ON likes (kind, at)");
    let made = ["p_pkey", "likes_src_kind_at_idx", "likes_kind_at_idx"];
    assert_eq!(named(&asked), made);
    asked.changes("INSERT INTO p VALUES (1), (2)");
    let edges = (0..12).map(|at| format!("({}, 1, {}, {at})", at % 2 + 1, at % 3));
    let edges: Vec<_> = edges.collect();
    let insert = format!(
        "INSERT INTO likes (src, dst, kind, at) VALUES {}",
        edges.join(", ")
    );
    asked.changes(&insert);
    let twice = "INSERT INTO likes (src, dst, kind, at) VALUES (2, 2, 0, 0)";
    asked.change_fails(twice, "only one may");
    let last = "MATCH (:p {id: 1})-[l:likes WHERE l.kind = 2]->() \
                RETURN l.at ORDER BY l.at DESC LIMIT 2";
    assert_eq!(numbers(&asked.gql(last)), [8, 2]);
    for (columns, why) in [
        ("src, dst", "the ends of edges"),
        ("src", "the ends of edges"),
        ("src, kind, dst", "after another column"),
        ("kind, src", "after another column"),
    ] {
        asked.sql_fails(&format!("CREATE INDEX ON likes ({columns})"), why);
    }
    asked.sql_fails("CREATE UNIQUE INDEX ON likes (src, at)", "of each node");
}

#[test]
fn a_column_of_texts_may_have_an_index_of_its_words() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE p (id INTEGER PRIMARY KEY, says TEXT NOT NULL, name VARCHAR(9))");
    asked.does("CREATE EDGE TABLE likes (FROM p TO p, why TEXT)");
    asked.does("CREATE INDEX ON p (says)");
    asked.does("CREATE INDEX words ON p USING bm25 (says)");
    asked.does("CREATE INDEX ON p USING bm25 (name)");
    assert_eq!(
        named(&asked),
        ["p_pkey", "p_says_idx", "words", "p_name_idx"]
    );
    asked.changes("INSERT INTO p VALUES (1, 'a b', 'c'), (2, 'd', NULL)");
    let found = "SELECT id FROM p WHERE says = 'd'";
    assert_eq!(numbers(&asked.sql(found)), [2]);
    asked.sql_fails("CREATE INDEX ON p USING bm25 (id)", "of no texts");
    asked.sql_fails(
        "CREATE INDEX ON likes USING bm25 (why)",
        "the words of edges",
    );
    for of in ["(lower(says))", "(says) WHERE id > 1"] {
        asked.sql_fails(
            &format!("CREATE INDEX ON p USING bm25 {of}"),
            "not supported",
        );
    }
    asked.does("CREATE INDEX other ON p USING bm25 (says)");
    asked.does("DROP INDEX other");
    asked.does("DROP INDEX words");
    asked.does("ALTER TABLE p DROP COLUMN name");
    assert_eq!(named(&asked), ["p_pkey", "p_says_idx"]);
}

#[test]
fn an_index_of_words_includes_what_tells_texts_apart() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE p (id INTEGER PRIMARY KEY, says TEXT, by TEXT, more JSONB)");
    for (included, why) in [
        ("more", "includes a column of this type"),
        ("by, more", "includes a column of this type"),
        ("says", "includes a column twice"),
        ("by, by", "includes a column twice"),
        ("nobody", "nobody"),
    ] {
        let text = format!("CREATE INDEX ON p USING bm25 (says) INCLUDE ({included})");
        asked.sql_fails(&text, why);
    }
    asked.does("CREATE INDEX ON p USING bm25 (says) INCLUDE (by, id)");
    assert_eq!(named(&asked), ["p_pkey", "p_says_by_id_idx"]);
}

#[test]
fn an_index_of_values_includes_others_in_name_only() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE p (id INTEGER PRIMARY KEY, a INTEGER, b TEXT, more JSONB)");
    asked.sql_fails("CREATE INDEX ON p (a) INCLUDE (nobody)", "nobody");
    asked.does("CREATE UNIQUE INDEX ON p (a) INCLUDE (b, more, a) WHERE b > 'c'");
    assert_eq!(named(&asked), ["p_pkey", "p_a_b_more_a1_idx"]);
    asked.does("ALTER TABLE p ALTER COLUMN more TYPE TEXT");
    assert_eq!(named(&asked), ["p_pkey", "p_a_b_more_a1_idx"]);
    asked.does("ALTER TABLE p DROP COLUMN more");
    assert_eq!(named(&asked), ["p_pkey"], "it goes with what it includes");
    asked.does("CREATE INDEX ON p (lower(b), upper(b), lower(b || 'x'))");
    assert_eq!(named(&asked), ["p_pkey", "p_lower_upper_lower1_idx"]);
}

const VALUES: [&str; 5] = ["NULL", "0", "1", "2", "3"];

/// What a query wants of `a`, `b` and `c`, and in what order.
fn asks() -> impl Strategy<Value = String> {
    let one = (
        select(&["a", "b", "c"][..]),
        select(&["=", "=", "<", ">=", ">"][..]),
        select(&VALUES[1..]),
    );
    let one = one.prop_map(|(column, op, value)| format!("{column} {op} {value}"));
    let order = select(
        &[
            "",
            " ORDER BY a, b, c, no LIMIT 4",
            " ORDER BY b DESC, no LIMIT 3",
            " ORDER BY b, no LIMIT 3",
            " ORDER BY c DESC, no LIMIT 2",
            " ORDER BY a DESC, no LIMIT 5",
        ][..],
    );
    (vec(one, 1..4), order).prop_map(|(all, order)| {
        let all = all.join(" AND ");
        format!("SELECT no, a, b, c FROM t WHERE {all}{order}")
    })
}

fn rows() -> impl Strategy<Value = Vec<[&'static str; 3]>> {
    let value = || select(&VALUES[..]);
    vec([value(), value(), value()], 1..24)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, max_shrink_time: 10_000, ..ProptestConfig::default() })]

    /// Whether by an index or not, a query finds the same.
    #[test]
    fn an_index_of_some_columns_answers_as_the_rows_do(
        there in rows(),
        asks in vec(asks(), 12),
        by in select(&["(a, b)", "(b, a, c)", "(c DESC, a)", "(a, b, c)"][..]),
    ) {
        let mut bare = Asked::default();
        bare.does("CREATE TABLE t (no INTEGER, a INTEGER, b INTEGER, c INTEGER)");
        let values = (0..).zip(&there);
        let values = values.map(|(no, [a, b, c])| format!("({no}, {a}, {b}, {c})"));
        let values: Vec<_> = values.collect();
        bare.changes(&format!("INSERT INTO t VALUES {}", values.join(", ")));
        let mut indexed = Asked::default().with(|_| bare.held().clone());
        indexed.does(&format!("CREATE INDEX i ON t {by}"));
        for text in &asks {
            let sorted = |asked: &Asked| {
                let [one, apart] = asked.held().sql(text, &BTreeMap::new()).unwrap();
                [one, apart].map(|answer| {
                    let rows = answer.rows().iter();
                    let mut rows: Vec<_> = rows.map(|row| format!("{row:?}")).collect();
                    if !text.contains("ORDER") {
                        rows.sort();
                    }
                    rows
                })
            };
            prop_assert_eq!(sorted(&indexed), sorted(&bare), "{}", text);
        }
    }
}

//= docs/tables.md#changing-a-table-that-is-in-use
//# With `USING INDEX`, a unique index that is there becomes a key of its
//# table, as in `ALTER TABLE task ADD PRIMARY KEY USING INDEX task_id`.
#[test]
fn an_index_comes_to_be_of_a_key() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE page (a INTEGER, b INTEGER, c TEXT)");
    asked.does("CREATE TABLE other (a INTEGER)");
    asked.changes("INSERT INTO page VALUES (1, 1, 'x'), (2, 1, NULL)");
    for index in [
        "CREATE UNIQUE INDEX one ON page (a)",
        "CREATE UNIQUE INDEX two ON page (c) NULLS NOT DISTINCT",
        "CREATE UNIQUE INDEX few ON page (a) WHERE b > 1",
        "CREATE UNIQUE INDEX low ON page (lower(c))",
        "CREATE UNIQUE INDEX again ON page (a DESC, b)",
        "CREATE INDEX many ON page (b)",
        "CREATE UNIQUE INDEX others ON other (a)",
    ] {
        asked.does(index);
    }
    for (index, why) in [
        ("few", "some rows or expressions"),
        ("low", "some rows or expressions"),
        ("again", "in another order"),
        ("many", "not unique"),
        ("others", "no index called others"),
        ("none", "no index called none"),
    ] {
        asked.sql_fails(
            &format!("ALTER TABLE page ADD UNIQUE USING INDEX {index}"),
            why,
        );
    }
    asked.does("ALTER TABLE page ADD CONSTRAINT page_pkey PRIMARY KEY USING INDEX one");
    asked.sql_fails("DROP INDEX one", "one");
    asked.sql_fails("DROP INDEX page_pkey", "table page");
    asked.change_fails("INSERT INTO page (b) VALUES (3)", "may not be null");
    asked.change_fails("INSERT INTO page (a) VALUES (1)", "only one may");
    asked.sql_fails(
        "ALTER TABLE page ADD UNIQUE USING INDEX page_pkey",
        "page_pkey",
    );
    asked.sql_fails(
        "ALTER TABLE page ADD CONSTRAINT more UNIQUE USING INDEX page_pkey",
        "page_pkey",
    );
    asked.does("ALTER TABLE page ADD UNIQUE USING INDEX two");
    asked.change_fails("INSERT INTO page (a) VALUES (3)", "only one may");
    asked.does("ALTER TABLE page DROP CONSTRAINT two");
    asked.changes("INSERT INTO page (a) VALUES (3)");
    asked.does("CREATE UNIQUE INDEX two ON page (c)");
    asked.does("ALTER TABLE page ADD CONSTRAINT called UNIQUE USING INDEX two");
    asked.changes("INSERT INTO page (a) VALUES (4)");
    asked.change_fails("INSERT INTO page VALUES (5, 5, 'x')", "only one may");
}

#[test]
fn a_key_is_named_after_what_its_index_keeps_beside_it() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE t (a INTEGER, b TEXT, c TEXT, UNIQUE (a) INCLUDE (b, c), PRIMARY KEY (b) INCLUDE (a))");
    asked.does("ALTER TABLE t ADD CONSTRAINT own UNIQUE (c) INCLUDE (a)");
    let catalog = asked.held().catalog();
    let (_, table) = catalog.standing().next().unwrap();
    let names: Vec<_> = table.keys().iter().map(|key| key.name().as_str()).collect();
    assert_eq!(names, ["t_pkey", "t_a_b_c_key", "own"]);
    let widths = table.keys().iter().map(|key| key.by().sorted().len());
    assert!(
        widths.into_iter().all(|width| width == 1),
        "only the key has to differ"
    );
    for (key, why) in [
        ("(a) INCLUDE (z)", "beside no column"),
        ("(z)", "of no column"),
    ] {
        asked.sql_fails(&format!("ALTER TABLE t ADD UNIQUE {key}"), why);
    }
}
