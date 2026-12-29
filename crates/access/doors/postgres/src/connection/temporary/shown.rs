//! Rows of one side of a connection, as whoever asks the other reads them.

use std::collections::BTreeMap;

use leaph_gql::ast::{Enumeration, ValueType};
use leaph_gql::type_check::Type;
use leaph_sql::Column;
use oleaph_gql::Answer;
use oleaph_query::{Text, Value};
use oleaph_system::written;

use super::looked::Named;

/// The types that a list may be of which is given as a parameter; those of any others are
/// written as texts. A `character` that says no length has one letter.
const LISTED: [&str; 17] = [
    "smallint",
    "integer",
    "bigint",
    "real",
    "double precision",
    "numeric",
    "text",
    "character varying",
    "boolean",
    "date",
    "time without time zone",
    "time with time zone",
    "timestamp without time zone",
    "timestamp with time zone",
    "interval",
    "uuid",
    "bytea",
];

/// The rows of a query, taken out of where it is asked and shown elsewhere.
#[derive(Debug)]
pub(in crate::connection) struct Shown {
    /// What begins the names of the parameters that have them.
    prefix: String,
    columns: Vec<Given>,
}

/// A column of them.
#[derive(Debug)]
struct Given {
    name: String,
    /// The type that its values are written as.
    ty: String,
    /// The type that they are of, where they are given as texts.
    read: Option<String>,
    /// That type, if it is an enumerated one.
    of: Option<Enumeration>,
}

impl Given {
    /// Those of `column`.
    fn of(column: &Column) -> Self {
        let name = column.name.clone();
        let text = |read: Option<String>, of: Option<&Enumeration>| Self {
            name: name.clone(),
            ty: "text".to_owned(),
            read,
            of: of.cloned(),
        };
        if let Some((of, many)) = enumeration(&column.value_type) {
            let ty = Named::of(of.name()).spelt();
            return text(Some(format!("{ty}{many}")), Some(of));
        }
        let Some(ty) = written(&column.value_type) else {
            return text(None, None);
        };
        if let Some(given) = listed(&ty) {
            // Only a cast says how long the values are.
            let read = Some(ty).filter(|ty| *ty != given);
            return Self {
                name,
                ty: given,
                read,
                of: None,
            };
        }
        text(Some(ty), None)
    }

    /// Whether its values are to be made texts before they are given.
    fn is_spelt(&self) -> bool {
        self.ty == "text"
    }
}

impl Shown {
    /// The rows with these `columns`, one of several that are told apart by `place`.
    pub(in crate::connection) fn new(place: usize, columns: &[Column]) -> Self {
        Self {
            prefix: format!("temp_{place}"),
            columns: columns.iter().map(Given::of).collect(),
        }
    }

    /// What the columns are called.
    pub(in crate::connection) fn names(&self) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| column.name.clone())
            .collect()
    }

    /// The enumerated types that the values of the columns are of, or arrays of those.
    pub(in crate::connection) fn types(&self) -> impl Iterator<Item = &Enumeration> {
        self.columns.iter().filter_map(|column| column.of.as_ref())
    }

    /// The query that has the rows of the query `of`, as they are to be
    /// [given](Self::given).
    pub(in crate::connection) fn reading(&self, of: &str) -> String {
        let places = (1..=self.columns.len()).map(|place| format!("c{place}"));
        let each = places.clone().zip(&self.columns).map(|(place, column)| {
            let spelt = if column.is_spelt() { "::text" } else { "" };
            format!("r.{place}{spelt}")
        });
        let (each, places) = (joined(each), joined(places));
        format!("SELECT {each} FROM ({of}) AS r({places})")
    }

    /// The query that has them again where they were [given](Self::given).
    pub(in crate::connection) fn query(&self) -> String {
        let columns = || (1_usize..).zip(&self.columns);
        let each = columns().map(|(place, column)| {
            let read = column.read.as_ref().map(|ty| format!("::{ty}"));
            format!("u.c{place}{}", read.unwrap_or_default())
        });
        let given =
            columns().map(|(place, column)| format!("${}_{place}::{}[]", self.prefix, column.ty));
        let places = columns().map(|(place, _)| format!("c{place}"));
        let (each, given, places) = (joined(each), joined(given), joined(places));
        format!("SELECT {each} FROM unnest({given}) AS u({places})")
    }

    /// The parameters that have the rows of `answer`, by their names.
    pub(in crate::connection) fn given(&self, answer: &Answer) -> BTreeMap<String, Value> {
        let columns = (0..self.columns.len()).map(|column| {
            let values = answer.rows().iter().map(|row| row.get(column).cloned());
            let values = values.map(|value| value.unwrap_or(Value::Null));
            let place = column.saturating_add(1);
            let name = format!("{}_{place}", self.prefix);
            (name, Value::List(values.collect()))
        });
        columns.collect()
    }

    /// `text`, which knows of [those types](Self::types).
    pub(in crate::connection) fn known(&self, text: Text) -> Text {
        self.types().fold(text, Text::knowing)
    }

    /// `text`, which reads them as those of `named`.
    pub(in crate::connection) fn beside(&self, text: Text, named: &Named) -> Text {
        let text = self.known(text);
        match named.whole() {
            Some(name) => text.beside(name, self.query(), self.names()),
            None => text,
        }
    }
}

fn joined(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(", ")
}

/// The type `written`, without what that says of lengths, if a list may be of it.
fn listed(written: &str) -> Option<String> {
    let (before, rest) = written.split_once('(').unwrap_or((written, ""));
    let after = rest.split_once(')').map_or("", |(_, after)| after);
    Some(format!("{before}{after}")).filter(|ty| LISTED.contains(&ty.as_str()))
}

/// The enumerated type that the values of `ty` are of, and what is written after that where
/// they are arrays of it.
fn enumeration(ty: &Type) -> Option<(&Enumeration, &'static str)> {
    match ty {
        Type::NonNull(inner) => enumeration(inner),
        Type::TypedList(inner) => enumeration(inner).map(|(of, _)| (of, "[]")),
        Type::Scalar(ValueType::Enumerated(of)) => Some((of, "")),
        Type::Scalar(_)
        | Type::Record(_)
        | Type::Path(_)
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Union(_)
        | Type::Unknown
        | Type::Never => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use leaph_gql::ast::Enumeration;
    use leaph_gql::type_check::NoSchema;
    use leaph_sql::{Column, Parsed, View, Views};
    use oleaph_gql::Answer;
    use oleaph_query::{Text, Value};

    use super::{Named, Shown};

    /// Whoever knows any name as that of an enumerated type.
    struct Moods;

    impl Views for Moods {
        fn view(&self, _: &str) -> Option<View> {
            None
        }

        fn enumeration(&self, _: &str) -> Option<Enumeration> {
            let labels = vec!["sad".to_owned(), "ok".to_owned()];
            Some(Enumeration::new("shop.mood".to_owned(), labels))
        }
    }

    fn columns(query: &str) -> Vec<Column> {
        let parsed = Parsed::with_views(query, &Moods).unwrap();
        parsed.shape(&NoSchema).unwrap().columns
    }

    #[test]
    fn rows_are_taken_out_as_what_a_list_may_be_of() {
        let shown = Shown::new(
            3,
            &columns(
                "SELECT 1::int AS id, 'x'::varchar(4) AS v, 'ok'::text::mood AS m, \
                 ARRAY['ok'::text::mood] AS ms, '{}'::jsonb AS j",
            ),
        );
        assert_eq!(shown.names(), ["id", "v", "m", "ms", "j"]);
        assert_eq!(
            shown.reading("TABLE t"),
            "SELECT r.c1, r.c2, r.c3::text, r.c4::text, r.c5::text \
             FROM (TABLE t) AS r(c1, c2, c3, c4, c5)"
        );
        assert_eq!(
            shown.query(),
            "SELECT u.c1, u.c2::character varying(4), u.c3::\"shop\".\"mood\", \
             u.c4::\"shop\".\"mood\"[], u.c5::jsonb \
             FROM unnest($temp_3_1::integer[], $temp_3_2::character varying[], \
             $temp_3_3::text[], $temp_3_4::text[], $temp_3_5::text[]) \
             AS u(c1, c2, c3, c4, c5)"
        );
        let types: Vec<_> = shown.types().map(Enumeration::name).collect();
        assert_eq!(types, ["shop.mood", "shop.mood"]);
    }

    #[test]
    fn a_text_knows_of_the_rows_and_their_types() {
        let of = Named::of("item");
        let plain = Shown::new(0, &columns("SELECT 1 AS id"));
        let typed = Shown::new(0, &columns("SELECT 'ok'::text::mood AS m"));
        let text = Text::sql("SELECT 1");
        assert_eq!(plain.known(text.clone()), text);
        assert_ne!(typed.known(text.clone()), text);
        assert_ne!(plain.beside(text.clone(), &of), text);
    }

    #[test]
    fn each_column_is_given_as_a_list() {
        let shown = Shown::new(1, &columns("SELECT 1 AS a, 2 AS b"));
        let none = [("temp_1_1", Vec::new()), ("temp_1_2", Vec::new())];
        let none = none.map(|(name, values)| (name.to_owned(), Value::List(values)));
        assert_eq!(shown.given(&Answer::default()), BTreeMap::from(none));
    }
}
