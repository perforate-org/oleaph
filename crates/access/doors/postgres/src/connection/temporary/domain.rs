//! Domains of the space, as the temporary tables of a connection come to have them.

use oleaph_gql::Path;
use oleaph_query::{Text, Value};

use super::looked::Named;

/// A domain by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::connection) struct Domain {
    schema: String,
    own: String,
}

impl Domain {
    /// The query for whether `named` is a domain: its name and schema if it is, by where names
    /// are looked for.
    pub(in crate::connection) fn found(named: &Named) -> String {
        format!(
            "SELECT quote_ident(n.nspname), quote_ident(t.typname) FROM pg_catalog.pg_type t \
             JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE t.typtype = 'd' AND t.oid = pg_catalog.to_regtype({})",
            literal(&named.spelt())
        )
    }

    /// The one that the first of `row` tell of, as [`Self::found`] has them.
    pub(in crate::connection) fn of(row: &[Value]) -> Option<Self> {
        let [Value::Text(schema), Value::Text(own), ..] = row else {
            return None;
        };
        Some(Self {
            schema: schema.clone(),
            own: own.clone(),
        })
    }

    /// What has its schema be there.
    pub(in crate::connection) fn housed(&self) -> String {
        format!("CREATE SCHEMA IF NOT EXISTS {}", self.schema)
    }

    /// What makes it, which `says` so of itself.
    pub(in crate::connection) fn made(&self, says: &str) -> String {
        format!("CREATE DOMAIN {}{says}", self.spelt())
    }

    /// What has it be there no more.
    pub(in crate::connection) fn dropped(&self) -> String {
        format!("DROP DOMAIN {}", self.spelt())
    }

    fn spelt(&self) -> String {
        format!("{}.{}", self.schema, self.own)
    }

    /// The query for it and those that it is one of, the last of those first: the schema and
    /// the name of each, and what it says of itself with the schemas of all that it names.
    pub(in crate::connection) fn told(&self) -> Text {
        let text = format!(
            "WITH RECURSIVE below(id, nth) AS (\
               SELECT pg_catalog.to_regtype({})::pg_catalog.oid, 0 \
               UNION ALL SELECT t.typbasetype, b.nth + 1 FROM pg_catalog.pg_type t \
               JOIN below b ON b.id = t.oid WHERE t.typtype = 'd') \
             SELECT quote_ident(n.nspname), quote_ident(t.typname), \
               ' AS ' || pg_catalog.format_type(t.typbasetype, t.typtypmod) \
               || coalesce(' DEFAULT ' || t.typdefault, '') \
               || CASE WHEN t.typnotnull THEN ' NOT NULL' ELSE '' END \
               || coalesce((SELECT string_agg(' CONSTRAINT ' || quote_ident(k.conname) || ' ' \
                 || pg_catalog.pg_get_constraintdef(k.oid), '' ORDER BY k.conname) \
                 FROM pg_catalog.pg_constraint k WHERE k.contypid = t.oid), '') \
             FROM below b JOIN pg_catalog.pg_type t ON t.oid = b.id \
             JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE t.typtype = 'd' ORDER BY b.nth DESC",
            literal(&self.spelt())
        );
        // Wherever names are looked for otherwise, it is the same.
        Text::sql(text).within(Path::of(""))
    }
}

/// `text` as a constant.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}
