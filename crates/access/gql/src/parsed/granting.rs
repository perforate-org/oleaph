//! The statements that say who sees what.

use leaph_gql::ast::{
    GrantPrivilege, GrantResourceSelector, GrantSubjectLiteral, GrantTarget, ObjectName,
    SimpleQueryStatement, Statement, StatementBlock,
};

use super::indexing::named;
use crate::catalog::permit::{Extent, Permit, Right, Selected};
use crate::plan::lower::Refused;

/// What the one graph there is may be called.
const HERE: [&str; 4] = [
    "CURRENT_GRAPH",
    "CURRENT_PROPERTY_GRAPH",
    "HOME_GRAPH",
    "HOME_PROPERTY_GRAPH",
];

/// Who is to see more or less from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a permit is given or taken back")]
pub enum Granting {
    /// Someone is permitted something.
    Grant {
        /// Who.
        to: Whom,
        /// What, which is at least one thing.
        permits: Vec<Permit>,
    },
    /// Permits that someone was given are taken back.
    Revoke {
        /// Who.
        from: Whom,
        /// What, which is at least one thing.
        permits: Vec<Permit>,
    },
}

/// Whom a permit is for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is one, or all")]
pub enum Whom {
    /// Whoever asks, signed or not.
    Everyone,
    /// The principal that has this text, which nobody checked.
    Principal(String),
}

/// What `block` changes of who sees what; `None` when it is of something
/// else, or of more than that.
pub(super) fn granting(block: &StatementBlock) -> Option<Result<Granting, Refused>> {
    let Statement::Query(query) = &block.first else {
        return None;
    };
    if !block.next.is_empty() || !query.rest.is_empty() || query.left.result.is_some() {
        return None;
    }
    match query.left.parts.as_slice() {
        [SimpleQueryStatement::Grant(grant)] => Some(permits(&grant.target).map(|permits| {
            let to = whom(&grant.subject);
            Granting::Grant { to, permits }
        })),
        [SimpleQueryStatement::Revoke(revoke)] => Some(permits(&revoke.target).map(|permits| {
            let from = whom(&revoke.subject);
            Granting::Revoke { from, permits }
        })),
        _ => None,
    }
}

fn whom(subject: &GrantSubjectLiteral) -> Whom {
    match subject {
        GrantSubjectLiteral::Public => Whom::Everyone,
        GrantSubjectLiteral::Principal(text) => Whom::Principal(text.clone()),
    }
}

/// The permits that `target` stands for.
fn permits(target: &GrantTarget) -> Result<Vec<Permit>, Refused> {
    let refuse = |what: &str| Err(Refused::Unsupported(what.to_owned()));
    let GrantTarget::Graph {
        privilege,
        graph,
        resource,
        condition,
    } = target
    else {
        return refuse("a permit of anything but the graph");
    };
    if !is_here(graph) {
        return refuse("a permit of another graph than CURRENT_GRAPH");
    }
    if condition.is_some() {
        return refuse("a permit with a condition");
    }
    let of = match resource {
        GrantResourceSelector::AllVertexLabels => Selected::AllNodes,
        GrantResourceSelector::Vertex { label } => Selected::Nodes(named(label)?),
        GrantResourceSelector::AllEdgeLabels => Selected::AllEdges,
        GrantResourceSelector::Edge { label } => Selected::Edges(named(label)?),
    };
    let is_of_edges = matches!(of, Selected::AllEdges | Selected::Edges(_));
    let permit = |right| Permit::new(of.clone(), right);
    match privilege {
        GrantPrivilege::Match => Ok(vec![permit(Right::See)]),
        GrantPrivilege::Traverse { direction: None } if is_of_edges => Ok(vec![permit(Right::See)]),
        GrantPrivilege::Traverse { direction: None } => refuse("TRAVERSE of nodes"),
        // The same edge would be there or not by how a query is written.
        GrantPrivilege::Traverse { direction: Some(_) } => {
            refuse("TRAVERSE in one direction alone")
        }
        GrantPrivilege::Read { properties } if properties.is_empty() => {
            Ok(vec![permit(Right::Read(Extent::All))])
        }
        GrantPrivilege::Read { properties } => {
            let each = properties.iter().map(|property| {
                let property = Extent::Property(named(property)?);
                Ok(permit(Right::Read(property)))
            });
            each.collect()
        }
        GrantPrivilege::Create { .. } | GrantPrivilege::Update { .. } | GrantPrivilege::Delete => {
            refuse("a permit to change the graph")
        }
    }
}

/// Whether `graph` is the graph that the statement is asked of.
fn is_here(graph: &ObjectName) -> bool {
    HERE.iter().any(|name| *graph == ObjectName::simple(*name))
}

#[cfg(test)]
mod tests {
    use super::{Extent, Granting, Permit, Right, Selected, Whom};
    use crate::catalog::name::Name;
    use crate::parsed::{Parsed, Unfit};

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    fn granting(text: &str) -> Granting {
        match Parsed::gql(text) {
            Err(Unfit::Granting(granting)) => granting,
            other => panic!("{text}: {other:?}"),
        }
    }

    /// What `text` permits everyone, where it begins with a privilege.
    fn permits(text: &str) -> Vec<Permit> {
        let granting = granting(&format!("GRANT {text} TO PUBLIC"));
        let Granting::Grant { to, permits } = granting else {
            panic!("{text}: {granting:?}");
        };
        assert_eq!(to, Whom::Everyone, "{text}");
        permits
    }

    #[test]
    fn a_grant_is_of_what_is_seen_and_read() {
        let person = || Selected::Nodes(name("Person"));
        let knows = || Selected::Edges(name("KNOWS"));
        let read = |property| Right::Read(Extent::Property(name(property)));
        let each = [
            (
                "MATCH ON GRAPH CURRENT_GRAPH NODES *",
                Selected::AllNodes,
                vec![Right::See],
            ),
            (
                "MATCH ON GRAPH HOME_GRAPH NODES Person",
                person(),
                vec![Right::See],
            ),
            (
                "MATCH ON GRAPH CURRENT_GRAPH EDGES *",
                Selected::AllEdges,
                vec![Right::See],
            ),
            (
                "TRAVERSE ON GRAPH CURRENT_GRAPH EDGES KNOWS",
                knows(),
                vec![Right::See],
            ),
            (
                "READ ON GRAPH CURRENT_GRAPH NODES Person",
                person(),
                vec![Right::Read(Extent::All)],
            ),
            (
                "READ ON GRAPH CURRENT_PROPERTY_GRAPH EDGES KNOWS {since, how}",
                knows(),
                vec![read("since"), read("how")],
            ),
        ];
        for (text, of, rights) in each {
            let rights = rights.into_iter();
            let expected: Vec<_> = rights.map(|right| Permit::new(of.clone(), right)).collect();
            assert_eq!(permits(text), expected, "{text}");
        }
    }

    #[test]
    fn it_is_for_one_principal_and_taken_back_from_them() {
        let permits = vec![Permit::new(Selected::AllNodes, Right::See)];
        let whom = || Whom::Principal("aaaaa-aa".to_owned());
        assert_eq!(
            granting("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PRINCIPAL 'aaaaa-aa'"),
            Granting::Grant {
                to: whom(),
                permits: permits.clone()
            }
        );
        assert_eq!(
            granting("REVOKE MATCH ON GRAPH CURRENT_GRAPH NODES * FROM PRINCIPAL 'aaaaa-aa'"),
            Granting::Revoke {
                from: whom(),
                permits
            }
        );
    }

    #[test]
    fn what_would_not_be_kept_to_is_refused() {
        for (text, what) in [
            ("MATCH ON GRAPH other NODES *", "another graph"),
            (
                "MATCH ON GRAPH CURRENT_GRAPH NODES P FOR (p:P) WHERE p.a = 1",
                "condition",
            ),
            (
                "TRAVERSE OUTGOING ON GRAPH CURRENT_GRAPH EDGES *",
                "one direction",
            ),
            (
                "TRAVERSE ON GRAPH CURRENT_GRAPH NODES *",
                "TRAVERSE of nodes",
            ),
            ("CREATE ON GRAPH CURRENT_GRAPH NODES *", "change the graph"),
            ("UPDATE ON GRAPH CURRENT_GRAPH NODES *", "change the graph"),
            ("DELETE ON GRAPH CURRENT_GRAPH NODES *", "change the graph"),
            ("EXECUTE ON PREPARED QUERY q", "anything but the graph"),
        ] {
            let both = [
                format!("GRANT {text} TO PUBLIC"),
                format!("REVOKE {text} FROM PUBLIC"),
            ];
            for said in both {
                let refused = Parsed::gql(&said).unwrap_err();
                assert!(matches!(refused, Unfit::Refused(_)), "{said}: {refused}");
                assert!(refused.to_string().contains(what), "{said}: {refused}");
            }
        }
    }

    #[test]
    fn a_grant_beside_anything_else_is_none() {
        let grant = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        for text in [
            format!("{grant} RETURN 1 AS one"),
            format!("{grant} NEXT RETURN 1 AS one"),
            format!("MATCH (n) {grant}"),
            format!("{grant} {grant}"),
            format!("RETURN 1 AS one NEXT {grant}"),
            format!("START TRANSACTION READ ONLY {grant} COMMIT"),
        ] {
            let parsed = Parsed::gql(&text);
            assert!(
                matches!(&parsed, Err(unfit) if !matches!(unfit, Unfit::Granting(_))),
                "{text}: {parsed:?}"
            );
        }
    }
}
