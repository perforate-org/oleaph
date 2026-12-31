//! `EXPLAIN ACCESS`, which asks what someone sees.

use leaph_gql::parser;

use super::permitting::granting::{Whom, whom};
use super::text::Text;
use crate::parsed::Unfit;

/// A statement that asks what someone sees, and why.
#[derive(Debug)]
pub struct Explaining {
    of: Whom,
    query: Option<Box<Text>>,
}

impl Explaining {
    /// Who sees it.
    #[must_use]
    pub const fn of(&self) -> &Whom {
        &self.of
    }

    /// The query whose nodes and edges it is about; `None` where that is the whole
    /// graph.
    #[must_use]
    pub fn query(&self) -> Option<&Text> {
        self.query.as_deref()
    }
}

/// What `text` asks of someone; `None` when it is of something else.
pub(super) fn explaining(text: &str) -> Option<Result<Explaining, Unfit>> {
    let asked = match parser::parse_explain_access(text)? {
        Ok(asked) => asked,
        Err(error) => return Some(Err(error.into())),
    };
    let query = asked.query.and_then(|at| text.get(at.start..at.end));
    Some(Ok(Explaining {
        of: whom(&asked.subject),
        query: query.map(|query| Box::new(Text::gql(query))),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::permitting::granting::Whom;
    use super::super::text::Text;
    use super::super::{Parsed, Unfit};

    #[test]
    fn it_is_about_a_query_or_the_whole_graph() {
        let explaining = |text: &str| match Parsed::of(&Text::gql(text)) {
            Err(Unfit::Explaining(explaining)) => {
                let query = explaining.query().map(|query| query.as_str().to_owned());
                (explaining.of().clone(), query)
            }
            other => panic!("{text}: {other:?}"),
        };
        let query = "MATCH (n:Post) RETURN n";
        let text = format!("EXPLAIN ACCESS FOR PRINCIPAL 'aaaaa-aa' {query}");
        let ada = Whom::Principal("aaaaa-aa".to_owned());
        assert_eq!(explaining(&text), (ada, Some(query.to_owned())));
        let whole = explaining("EXPLAIN ACCESS FOR PUBLIC");
        assert_eq!(whole, (Whom::Everyone, None));
        let parsed = Parsed::of(&Text::gql("EXPLAIN ACCESS FOR ada"));
        assert!(matches!(parsed, Err(Unfit::Invalid(_))), "{parsed:?}");
    }
}
