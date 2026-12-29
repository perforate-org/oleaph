//! Permits as the statements that grant them.

use oleaph_gql::{Extent, Permit, Right, Selected, Test, wording};

use super::condition::{compared, constant};
use super::{literal, quoted};

/// The statement that grants `permit` to the principal `to`, or to everyone: in
/// GQL, or in SQL where that alone grants such a permit.
#[must_use]
pub fn granted(permit: &Permit, to: Option<&str>) -> String {
    if let Some(written) = wording(permit) {
        let to = to.map_or_else(
            || "PUBLIC".to_owned(),
            |to| format!("PRINCIPAL {}", literal(to)),
        );
        return format!("GRANT {written} TO {to}");
    }
    let columns = if let Right::Select(Extent::Property(column)) = permit.right() {
        format!(" ({})", quoted(column.as_str()))
    } else {
        String::new()
    };
    let table = match permit.of() {
        Selected::Nodes(label) | Selected::Edges(label) => label.as_str(),
        Selected::AllNodes | Selected::AllEdges => "*",
    };
    let asked = permit.condition().map(|when| {
        let own: Vec<_> = when.own().iter().map(asked).collect();
        format!(" WHERE {}", own.join(" AND "))
    });
    let when = asked.unwrap_or_default();
    let to = to.map_or_else(|| "PUBLIC".to_owned(), quoted);
    format!("GRANT SELECT{columns} ON {}{when} TO {to}", quoted(table))
}

/// What `test` asks, as a `GRANT` takes it.
fn asked(test: &Test) -> String {
    let values = test.values().filter(|values| values.len() > 1);
    values.map_or_else(
        || compared(test, None),
        |values| {
            let column = quoted(test.property().as_str());
            let values: Vec<_> = values.into_iter().map(constant).collect();
            format!("({column} IN ({}))", values.join(", "))
        },
    )
}

#[cfg(test)]
mod tests {
    use oleaph_gql::{Allowed, Extent, Name, Permit, Proviso, Right, Selected, Test, Value};

    use super::granted;

    #[test]
    fn a_permit_is_the_statement_that_grants_it() {
        let name = |name: &str| Name::new(name).unwrap();
        let post = || Selected::Nodes(name("post"));
        let see = Permit::new(post(), Right::See);
        let says = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES post TO";
        assert_eq!(granted(&see, None), format!("{says} PUBLIC"));
        let one = granted(&see, Some("aa-b"));
        assert_eq!(one, format!("{says} PRINCIPAL 'aa-b'"));
        let all = Permit::new(post(), Right::Select(Extent::All));
        assert_eq!(granted(&all, None), "GRANT SELECT ON post TO PUBLIC");
        let own = Proviso::new(vec![Test::asker(name("owner"))], None).unwrap();
        let title = Right::Select(Extent::Property(name("Title")));
        let title = Permit::new(Selected::Nodes(name("order")), title).when(own);
        assert_eq!(
            granted(&title.unwrap(), Some("aa-b")),
            "GRANT SELECT (\"Title\") ON \"order\" WHERE (owner = CURRENT_USER) TO \"aa-b\""
        );
    }

    /// `GRANT` takes no array, which is how the catalog tells of several.
    #[test]
    fn one_of_several_is_asked_for_by_in() {
        let name = |name: &str| Name::new(name).unwrap();
        let own = Proviso::new(vec![Test::asker(name("owner"))], None).unwrap();
        let permit = Permit::new(Selected::Nodes(name("post")), Right::Select(Extent::All));
        let allowed = Allowed::from_iter([permit.when(own).unwrap()]);
        for (names, says) in [
            (&["a"][..], "(owner = 'a'::text)"),
            (&["a", "b"], "(owner IN ('a'::text, 'b'::text))"),
        ] {
            let names = names.iter().map(|&one| Value::Text(one.to_owned()));
            let names: Vec<_> = names.collect();
            let asked = allowed.asked_by(&names);
            let said: Vec<_> = asked.iter().map(|one| granted(one, None)).collect();
            assert_eq!(
                said,
                [format!("GRANT SELECT ON post WHERE {says} TO PUBLIC")]
            );
        }
    }
}
