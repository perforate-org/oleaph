//! What connections say of what is declared.

use super::super::client::{Client, over};
use super::super::follow;

#[test]
fn a_comment_is_said_within_a_transaction_or_not_at_all() {
    over(62, async |server| {
        let mut one = Client::of(server).await;
        let said = "SELECT obj_description('t'::regclass) AS d";
        let script = [
            ("CREATE TABLE t (id INT)", "CREATE TABLE, idle"),
            ("COMMENT ON TABLE t IS 'one'", "COMMENT, idle"),
            ("BEGIN", "BEGIN, within"),
            ("COMMENT ON TABLE t IS 'two'", "COMMENT, within"),
            ("ROLLBACK", "ROLLBACK, idle"),
            (said, "gives [d:25], (one), SELECT 1, idle"),
            ("BEGIN", "BEGIN, within"),
            ("COMMENT ON TABLE t IS 'two'", "COMMENT, within"),
            ("COMMIT", "COMMIT, idle"),
            (said, "gives [d:25], (two), SELECT 1, idle"),
            ("COMMENT ON TABLE u IS 'x'", "error 42P01, idle"),
            ("COMMENT ON COLUMN t.a IS 'x'", "error 42703, idle"),
            ("COMMENT ON CONSTRAINT c ON t IS 'x'", "error 42704, idle"),
            ("COMMENT ON INDEX i IS 'x'", "error 42P01, idle"),
            ("COMMENT ON SEQUENCE s IS 'x'", "error 42P01, idle"),
        ];
        follow(&mut one, &script).await;
    });
}
