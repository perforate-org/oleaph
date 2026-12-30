//! What the console asks of a space's data: a statement in GQL, or which
//! statements were asked.

use std::collections::BTreeMap;

use oleaph_meta::SpaceName;
use oleaph_query::Queries;

use super::watch::statements;
use crate::Net;
use crate::args::looking::Asks;

/// What an operator asks of a space's data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ask {
    /// What its graph answers to a statement in GQL.
    Gql(String),
    /// How often each statement was asked of it, on every node, or that they
    /// are noted with their values.
    Statements(Asks),
}

impl Ask {
    /// What `line` asks: a command, the name of the space, and the rest.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["gql", _, ..] => statement(line).map(Self::Gql),
            ["statements", _, options @ ..] => Asks::parse(options).map(Self::Statements),
            _ => None,
        }
    }

    /// What it comes to for the space `name`.
    pub(crate) async fn answer(self, net: Net<'_>, name: SpaceName) -> String {
        let client = match crate::transacting(net) {
            Ok(client) => client,
            Err(error) => return format!("error: {error}"),
        };
        // Its leaders may still be unknown to it.
        let _learned = client.learn().await;
        let Some(space) = client.space(&name) else {
            return format!("error: there is no space {name}");
        };
        match self {
            Self::Gql(statement) => {
                let queries = Queries::new(&client);
                match queries.gql(space, &statement, &BTreeMap::new()).await {
                    Ok(answer) => format!("ok: {}", oleaph_query::json::answer(&answer)),
                    Err(error) => format!("error: {error}"),
                }
            }
            Self::Statements(asks) => {
                statements::look(net.1.clone(), &client, (space, name), asks).await
            }
        }
    }
}

/// The rest of `line` after its first two words, as it was typed: a
/// statement may have more than one space in a string.
fn statement(line: &str) -> Option<String> {
    let after = |text: &str| {
        let (_word, rest) = text.trim_start().split_once(char::is_whitespace)?;
        Some(rest.trim().to_owned())
    };
    after(&after(line)?).filter(|statement| !statement.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{Ask, statement};
    use crate::args::looking::Asks;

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

    #[test]
    fn a_line_tells_what_is_asked() {
        let asked = Ask::parse("gql notes MATCH (n)  RETURN n");
        assert_eq!(asked, Some(Ask::Gql("MATCH (n)  RETURN n".to_owned())));
        let asks = Asks::parse(&["--by", "count"]).unwrap();
        let counted = Ask::parse("statements notes --by count");
        assert_eq!(counted, Some(Ask::Statements(asks)));
        for line in [
            "gql notes",
            "statements",
            "statements notes --loud",
            "apps notes",
        ] {
            assert_eq!(Ask::parse(line), None, "{line}");
        }
    }
}
