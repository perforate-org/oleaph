//! A statement in GQL, asked of a space's graph from the console.

use std::collections::BTreeMap;

use oleaph_meta::SpaceName;
use oleaph_query::Queries;

use crate::Net;

/// The rest of `line` after its first two words, as it was typed: a
/// statement may have more than one space in a string.
pub(crate) fn statement(line: &str) -> Option<String> {
    let after = |text: &str| {
        let (_word, rest) = text.trim_start().split_once(char::is_whitespace)?;
        Some(rest.trim().to_owned())
    };
    after(&after(line)?).filter(|statement| !statement.is_empty())
}

/// What the graph of the space `name` answers to `statement`, as one
/// line of the JSON that `--http-gql` answers with.
pub(crate) async fn ask(net: Net<'_>, name: &SpaceName, statement: &str) -> String {
    let client = match crate::transacting(net) {
        Ok(client) => client,
        Err(error) => return format!("error: {error}"),
    };
    // Its leaders may still be unknown to it.
    let _learned = client.learn().await;
    let Some(space) = client.space(name) else {
        return format!("error: there is no space {name}");
    };
    let queries = Queries::new(&client);
    match queries.gql(space, statement, &BTreeMap::new()).await {
        Ok(answer) => format!("ok: {}", oleaph_query::json::answer(&answer)),
        Err(error) => format!("error: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::statement;

    #[test]
    fn a_statement_is_the_rest_of_its_line() {
        assert_eq!(
            statement(" gql  notes   INSERT (:Name {at: 'a  b'}) "),
            Some("INSERT (:Name {at: 'a  b'})".to_owned()),
            "with the spaces in it"
        );
        assert_eq!(statement("gql notes"), None);
        assert_eq!(statement("gql notes  "), None);
    }
}
