//! Columns of vectors, as the clients of pgvector use them.

use super::super::client::{Asks, Client, over};
use super::super::follow;

#[test]
fn a_client_of_pgvector_finds_what_is_near() {
    over(167, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            (
                "CREATE EXTENSION IF NOT EXISTS vector",
                "CREATE EXTENSION, idle",
            ),
            (
                "CREATE TABLE face (id INT PRIMARY KEY, who INT, likes vector(2))",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO face VALUES (1, 1, '[1,0]'), (2, 1, '[3,4]'), (3, 2, '[0,0.5]'), \
                 (4, 2, NULL)",
                "INSERT 0 4, idle",
            ),
            (
                "SELECT id, likes FROM face ORDER BY likes <-> '[0,1]' LIMIT 1",
                "gives [id:23 likes:16376(2)], (3 [0,0.5]), SELECT 1, idle",
            ),
            (
                "SELECT likes <-> '[0,0]' AS far FROM face WHERE id = 2",
                "gives [far:701], (5), SELECT 1, idle",
            ),
            (
                "SELECT avg(likes) AS mean FROM face",
                "gives [mean:16376], ([1.3333334,1.5]), SELECT 1, idle",
            ),
            ("SELECT likes <-> '[1]' FROM face", "error 22000, idle"),
            ("SELECT 'a'::vector", "error 22P02, idle"),
            (
                "INSERT INTO face VALUES (5, 1, '[1,2,3]')",
                "error 22000, idle",
            ),
            ("SET hnsw.ef_search = 100", "note 00000, SET, idle"),
            (
                "COPY face TO STDOUT",
                r#"out 0 [0, 0, 0], "1\t1\t[1,0]\n", "2\t1\t[3,4]\n", "3\t2\t[0,0.5]\n", "4\t2\t\\N\n", all, COPY 4, idle"#,
            ),
        ];
        follow(&mut one, &script).await;
        let copied = Asks::default().copy("COPY face FROM STDIN", "6\t1\t[9,9]\n");
        assert_eq!(one.told(copied).await, "in 0 [0, 0, 0], COPY 1, idle");
        // Whether the client says what the parameter is, or leaves it to be told.
        for oids in [&[][..], &[16376]] {
            let asked = "SELECT id FROM face WHERE who = 1 ORDER BY likes <-> $1 LIMIT 2";
            let asks = Asks::default().parse("near", asked, oids).describe("Snear");
            let asks = asks.bind(("", "near"), &[Some("[8,8]")]).execute("", 0);
            assert_eq!(
                one.told(asks.close("Snear").sync()).await,
                "parsed, takes [16376], gives [id:23], bound, (6), (2), SELECT 2, closed, idle",
                "{oids:?}"
            );
        }
        let added = Asks::default().run(
            "INSERT INTO face VALUES ($1, 1, $2)",
            &[Some("7"), Some("[8,8]")],
        );
        let told = one.told(added.sync()).await;
        assert!(told.ends_with("INSERT 0 1, idle"), "{told}");
        // There is no node here that could be asked what the index has.
        let indexed = [
            (
                "CREATE INDEX ON face USING hnsw (likes vector_cosine_ops) WITH (m = 16)",
                "CREATE INDEX, idle",
            ),
            (
                "SELECT indexdef FROM pg_indexes WHERE indexname = 'face_likes_idx'",
                "gives [indexdef:25], (CREATE INDEX face_likes_idx ON public.face USING hnsw (likes vector_cosine_ops)), SELECT 1, idle",
            ),
        ];
        follow(&mut one, &indexed).await;
    });
}
