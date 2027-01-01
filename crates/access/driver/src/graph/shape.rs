//! What a query says, without what it is about.

use oleaph_statements::Language;

/// The query `text` with a `?` for each value that is written in it: so it is
/// that a program may tell of it, and that Oleaph's console words it as well.
///
/// It is in SQL if `language` is what [`Language::name`] calls that, and in GQL
/// otherwise.
#[must_use]
pub fn shape(language: &str, text: &str) -> String {
    let language = if language == Language::Sql.name() {
        Language::Sql
    } else {
        Language::Gql
    };
    oleaph_statements::shape(language, text)
}

#[cfg(test)]
mod tests {
    use super::shape;

    /// `"` holds a value in GQL, and a name in SQL.
    #[test]
    fn a_language_is_known_by_its_name() {
        let text = "SELECT \"a\", 'b', 3";
        assert_eq!(shape("sql", text), "SELECT \"a\", ?");
        assert_eq!(shape("gql", text), "SELECT ?");
    }
}
