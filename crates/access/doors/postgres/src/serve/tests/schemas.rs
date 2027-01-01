//! What is in schemas other than `public`.

use super::client::{Client, over};
use super::follow;

#[test]
fn tables_are_made_in_schemas_and_found_there() {
    over(137, async |server| {
        let mut client = Client::of(server).await;
        follow(
            &mut client,
            &[
                ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
                ("CREATE SCHEMA SHOP", "error 42P06, idle"),
                (
                    "CREATE SCHEMA IF NOT EXISTS shop",
                    "note 00000, CREATE SCHEMA, idle",
                ),
                ("CREATE SCHEMA pg_shop", "error 0A000, idle"),
                ("CREATE TABLE gone.item (id INT)", "error 3F000, idle"),
                (
                    "CREATE TABLE shop.item (id INT PRIMARY KEY, name TEXT, CONSTRAINT \
                     one_name UNIQUE (name))",
                    "CREATE TABLE, idle",
                ),
                ("CREATE TABLE shop.item (id INT)", "error 42P07, idle"),
                (
                    "CREATE TABLE item (id INT PRIMARY KEY)",
                    "CREATE TABLE, idle",
                ),
                (
                    "INSERT INTO shop.item VALUES (1, 'a'), (2, 'b')",
                    "INSERT 0 2, idle",
                ),
                (
                    "INSERT INTO shop.item VALUES (3, 'a') ON CONFLICT ON CONSTRAINT one_name \
                     DO UPDATE SET name = 'c' RETURNING id, name",
                    "gives [id:23 name:25], (1 c), INSERT 0 1, idle",
                ),
                (
                    "INSERT INTO shop.item VALUES (2, 'x') ON CONFLICT ON CONSTRAINT \
                     item_pkey DO NOTHING",
                    "INSERT 0 0, idle",
                ),
                (
                    "SELECT id, name FROM shop.item ORDER BY id",
                    "gives [id:23 name:25], (1 c), (2 b), SELECT 2, idle",
                ),
                ("SELECT * FROM item", "gives [id:23], SELECT 0, idle"),
                (
                    "SELECT shop.item.name FROM shop.item WHERE shop.item.id = 1",
                    "gives [name:25], (c), SELECT 1, idle",
                ),
                ("SELECT id FROM gone.item", "error 42P01, idle"),
                ("INSERT INTO gone.item VALUES (1)", "error 42P01, idle"),
                (
                    "EXPLAIN SELECT name FROM shop.item WHERE id = 1",
                    "gives [QUERY PLAN:25], (Index Scan using item_pkey on item), (  Index \
                     Cond: (id = 1)), (  Filter: (item.id = 1)), EXPLAIN, idle",
                ),
                (
                    "COPY shop.item (id) TO STDOUT",
                    "out 0 [0], \"1\\n\", \"2\\n\", all, COPY 2, idle",
                ),
                ("DELETE FROM shop.item", "DELETE 2, idle"),
                ("DROP TABLE shop.item, item", "DROP TABLE, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn names_are_looked_for_along_the_path() {
    over(138, async |server| {
        let mut client = Client::of(server).await;
        follow(
            &mut client,
            &[
                ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
                ("CREATE TABLE t (k INT PRIMARY KEY)", "CREATE TABLE, idle"),
                ("SET search_path TO shop, public", "SET, idle"),
                (
                    "SELECT current_schema(), current_schemas(false), current_schemas(true)",
                    "gives [current_schema:25 current_schemas:1009 current_schemas:1009], \
                     (shop {shop,public} {pg_catalog,shop,public}), SELECT 1, idle",
                ),
                (
                    "CREATE TABLE t (id SERIAL PRIMARY KEY, name TEXT)",
                    "CREATE TABLE, idle",
                ),
                ("INSERT INTO t (name) VALUES ('mine')", "INSERT 0 1, idle"),
                ("INSERT INTO public.t VALUES (7)", "INSERT 0 1, idle"),
                (
                    "SELECT * FROM t",
                    "gives [id:23 name:25], (1 mine), SELECT 1, idle",
                ),
                (
                    "SELECT nextval('t_id_seq')",
                    "gives [nextval:20], (2), SELECT 1, idle",
                ),
                (
                    "SELECT 't'::regclass, 'public.t'::regclass",
                    "gives [regclass:25 regclass:25], (t public.t), SELECT 1, idle",
                ),
                (
                    "SELECT relname FROM pg_class WHERE relnamespace = \
                     current_schema()::regnamespace ORDER BY relname",
                    "gives [relname:19], (t), (t_id_seq), (t_pkey), SELECT 3, idle",
                ),
                ("SET search_path TO gone, public", "SET, idle"),
                ("SELECT * FROM t", "gives [k:23], (7), SELECT 1, idle"),
                (
                    "SELECT current_schema(), 't'::regclass, 'shop.t'::regclass",
                    "gives [current_schema:25 regclass:25 regclass:25], (public t shop.t), \
                     SELECT 1, idle",
                ),
                ("SET search_path TO gone", "SET, idle"),
                ("SELECT k FROM t", "error 42P01, idle"),
                ("CREATE TABLE u (k INT)", "error 3F000, idle"),
                (
                    "SELECT current_schema()",
                    "gives [current_schema:25], (-), SELECT 1, idle",
                ),
                (
                    "SELECT count(*) > 0 AS any FROM pg_class",
                    "gives [any:16], (t), SELECT 1, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn what_is_in_a_schema_goes_and_moves() {
    over(139, async |server| {
        let mut client = Client::of(server).await;
        follow(
            &mut client,
            &[
                ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
                ("CREATE SCHEMA back", "CREATE SCHEMA, idle"),
                (
                    "CREATE TYPE shop.mood AS ENUM ('ok', 'sad')",
                    "CREATE TYPE, idle",
                ),
                (
                    "CREATE TABLE shop.item (id SERIAL PRIMARY KEY, m shop.mood DEFAULT 'ok')",
                    "CREATE TABLE, idle",
                ),
                (
                    "CREATE TABLE back.part (id INT PRIMARY KEY, of INT REFERENCES shop.item)",
                    "CREATE TABLE, idle",
                ),
                ("INSERT INTO shop.item DEFAULT VALUES", "INSERT 0 1, idle"),
                ("INSERT INTO back.part VALUES (1, 9)", "error 23503, idle"),
                (
                    "SELECT m, 'sad'::shop.mood FROM shop.item",
                    "gives [m:134217731 mood:25], (ok sad), SELECT 1, idle",
                ),
                ("DROP SCHEMA shop", "error 2BP01, idle"),
                ("ALTER SCHEMA shop RENAME TO back", "error 42P06, idle"),
                ("ALTER SCHEMA shop RENAME TO store", "ALTER SCHEMA, idle"),
                (
                    "INSERT INTO store.item DEFAULT VALUES RETURNING id, m",
                    "gives [id:23 m:134217731], (2 ok), INSERT 0 1, idle",
                ),
                ("INSERT INTO back.part VALUES (1, 2)", "INSERT 0 1, idle"),
                (
                    "ALTER TABLE store.item SET SCHEMA back",
                    "ALTER TABLE, idle",
                ),
                ("ALTER TABLE back.item SET SCHEMA gone", "error 3F000, idle"),
                (
                    "SELECT id FROM back.item ORDER BY id",
                    "gives [id:23], (1), (2), SELECT 2, idle",
                ),
                (
                    "SELECT pg_get_serial_sequence('back.item', 'id')",
                    "gives [pg_get_serial_sequence:25], (back.item_id_seq), SELECT 1, idle",
                ),
                ("DROP SCHEMA store", "error 2BP01, idle"),
                ("DROP SCHEMA store CASCADE", "note 00000, DROP SCHEMA, idle"),
                ("ALTER TABLE back.item DROP COLUMN m", "error 42703, idle"),
                ("DROP SCHEMA store", "error 3F000, idle"),
                ("DROP SCHEMA store", "error 3F000, idle"),
                (
                    "DROP SCHEMA IF EXISTS store",
                    "note 00000, DROP SCHEMA, idle",
                ),
                (
                    "DELETE FROM back.part; DELETE FROM back.item",
                    "DELETE 1, DELETE 2, idle",
                ),
                ("DROP SCHEMA back CASCADE", "note 00000, DROP SCHEMA, idle"),
                ("SELECT id FROM back.item", "error 42P01, idle"),
                ("DROP SCHEMA public", "error 0A000, idle"),
                ("BEGIN", "BEGIN, within"),
                ("CREATE SCHEMA shop", "CREATE SCHEMA, within"),
                (
                    "CREATE TABLE shop.item (id INT PRIMARY KEY)",
                    "CREATE TABLE, within",
                ),
                ("INSERT INTO shop.item VALUES (1)", "INSERT 0 1, within"),
                (
                    "SELECT * FROM shop.item",
                    "gives [id:23], (1), SELECT 1, within",
                ),
                ("ROLLBACK", "ROLLBACK, idle"),
                ("SELECT * FROM shop.item", "error 42P01, idle"),
                ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
            ],
        )
        .await;
    });
}
