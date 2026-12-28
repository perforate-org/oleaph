//! The statements that say who sees what.

use std::collections::BTreeSet;

use leaph_gql::ast::{
    CmpOp, GrantChain, GrantChainDirection, GrantComparison, GrantCondition,
    GrantConditionSelector, GrantEdgeEnd, GrantPrivilege, GrantResourceSelector,
    GrantSubjectLiteral, GrantTarget, GrantValueExpr, ObjectName, SimpleQueryStatement, Statement,
    StatementBlock,
};

use super::indexing::named;
use crate::catalog::Named;
use crate::catalog::permit::condition::{Heading, Leg, Proviso, Test, Tip, Trail, Unconditional};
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

impl Granting {
    /// The names that whoever is granted something is to write by. Something is
    /// to go by each of them first, for they cannot have it do so themselves.
    #[must_use]
    pub fn names(&self) -> Vec<Named> {
        match self {
            Self::Grant { permits, .. } => {
                let names: BTreeSet<_> = permits.iter().flat_map(Permit::written).collect();
                names.into_iter().collect()
            }
            Self::Revoke { .. } => Vec::new(),
        }
    }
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
    let of = match resource {
        GrantResourceSelector::AllVertexLabels => Selected::AllNodes,
        GrantResourceSelector::Vertex { label } => Selected::Nodes(named(label)?),
        GrantResourceSelector::AllEdgeLabels => Selected::AllEdges,
        GrantResourceSelector::Edge { label } => Selected::Edges(named(label)?),
    };
    let is_of_edges = matches!(of, Selected::AllEdges | Selected::Edges(_));
    let permit = |right| Permit::new(of.clone(), right);
    let each = |properties: &[String], right: fn(Extent) -> Right| {
        if properties.is_empty() {
            return Ok(vec![permit(right(Extent::All))]);
        }
        let each = properties.iter().map(|property| {
            let property = Extent::Property(named(property)?);
            Ok(permit(right(property)))
        });
        each.collect()
    };
    let permits: Result<Vec<_>, Refused> = match privilege {
        GrantPrivilege::Match => Ok(vec![permit(Right::See)]),
        GrantPrivilege::Traverse { direction: None } if is_of_edges => Ok(vec![permit(Right::See)]),
        GrantPrivilege::Traverse { direction: None } => refuse("TRAVERSE of nodes"),
        // The same edge would be there or not by how a query is written.
        GrantPrivilege::Traverse { direction: Some(_) } => {
            refuse("TRAVERSE in one direction alone")
        }
        GrantPrivilege::Read { properties } => each(properties, Right::Read),
        GrantPrivilege::Create { properties } => each(properties, Right::Create),
        GrantPrivilege::Update { properties } => each(properties, Right::Update),
        GrantPrivilege::Delete => Ok(vec![permit(Right::Delete)]),
    };
    let Some(said) = condition else {
        return permits;
    };
    let when = conditional(said, &of)?;
    let permits = permits?.into_iter();
    let permits = permits.map(|always| always.when(when.clone()));
    permits.collect::<Result<_, _>>().map_err(refused)
}

fn refused(why: Unconditional) -> Refused {
    Refused::Unsupported(format!("a permit with this condition: {why}"))
}

/// What `said` is, for a permit of what is selected by `of`.
fn conditional(said: &GrantCondition, of: &Selected) -> Result<Proviso, Refused> {
    let label = named(said.selector.label())?;
    let is_same = match (&said.selector, of) {
        (GrantConditionSelector::Vertex { .. }, Selected::Nodes(of))
        | (GrantConditionSelector::Edge { .. }, Selected::Edges(of)) => *of == label,
        _ => false,
    };
    if !is_same {
        return Err(Refused::Unsupported(
            "a condition of another label than the permit names".to_owned(),
        ));
    }
    let trail = said.chain.as_deref().map(|chain| {
        if chain.source_variable == said.selector.variable() {
            trail(chain)
        } else {
            Err(Refused::Unbound(chain.source_variable.clone()))
        }
    });
    let own = tests(&said.predicate.conjuncts)?;
    if let GrantConditionSelector::Edge {
        ends: Some(ends), ..
    } = &said.selector
    {
        let ends = [end(ends.source.as_ref())?, end(ends.destination.as_ref())?];
        return match trail {
            None => Proviso::between(own, ends).map_err(refused),
            Some(_) => Err(refused(Unconditional::Misplaced)),
        };
    }
    Proviso::new(own, trail.transpose()?).map_err(refused)
}

fn end(said: Option<&GrantEdgeEnd>) -> Result<Option<Tip>, Refused> {
    let end = said.map(|said| {
        Ok(Tip {
            label: named(&said.label)?,
            tests: tests(&said.conjuncts)?,
        })
    });
    end.transpose()
}

fn trail(chain: &GrantChain) -> Result<Trail, Refused> {
    let legs = chain.hops.iter().map(|hop| {
        Ok(Leg {
            edge: named(&hop.edge_label)?,
            heading: match hop.direction {
                GrantChainDirection::Right => Heading::Onward,
                GrantChainDirection::Left => Heading::Backward,
                GrantChainDirection::Undirected => Heading::Either,
            },
            to: named(&hop.label)?,
        })
    });
    let legs = legs.collect::<Result<_, Refused>>()?;
    Trail::new(legs, tests(&chain.terminal_conjuncts)?).map_err(refused)
}

fn tests(all: &[GrantComparison]) -> Result<Vec<Test>, Refused> {
    let test = |said: &GrantComparison| {
        let property = named(&said.property)?;
        match &said.value {
            GrantValueExpr::Literal(value) => {
                Test::new(property, said.op.into(), value).map_err(refused)
            }
            GrantValueExpr::MsgCaller if said.op == CmpOp::Eq => Ok(Test::asker(property)),
            GrantValueExpr::MsgCaller => Err(Refused::Unsupported(
                "MSG_CALLER() with anything but =".to_owned(),
            )),
        }
    };
    all.iter().map(test).collect()
}

/// Whether `graph` is the graph that the statement is asked of.
fn is_here(graph: &ObjectName) -> bool {
    HERE.iter().any(|name| *graph == ObjectName::simple(*name))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::{
        Extent, Granting, Heading, Leg, Named, Permit, Proviso, Right, Selected, Test, Tip, Trail,
        Whom,
    };
    use crate::catalog::name::Name;
    use crate::catalog::permit::condition::Comparison;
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
    fn a_grant_may_be_to_change_the_graph() {
        let post = || Selected::Nodes(name("Post"));
        let some = |property| Extent::Property(name(property));
        for (text, of, rights) in [
            (
                "CREATE ON GRAPH CURRENT_GRAPH NODES *",
                Selected::AllNodes,
                vec![Right::Create(Extent::All)],
            ),
            (
                "CREATE ON GRAPH CURRENT_GRAPH NODES Post {title, body}",
                post(),
                vec![Right::Create(some("title")), Right::Create(some("body"))],
            ),
            (
                "UPDATE ON GRAPH CURRENT_GRAPH EDGES KNOWS {since}",
                Selected::Edges(name("KNOWS")),
                vec![Right::Update(some("since"))],
            ),
            (
                "UPDATE ON GRAPH CURRENT_GRAPH EDGES *",
                Selected::AllEdges,
                vec![Right::Update(Extent::All)],
            ),
            (
                "DELETE ON GRAPH CURRENT_GRAPH NODES Post",
                post(),
                vec![Right::Delete],
            ),
        ] {
            let rights = rights.into_iter();
            let expected: Vec<_> = rights.map(|right| Permit::new(of.clone(), right)).collect();
            assert_eq!(permits(text), expected, "{text}");
        }
    }

    #[test]
    fn a_change_of_an_edge_may_go_by_its_ends() {
        let end = |label, tests| {
            let label = name(label);
            Some(Tip { label, tests })
        };
        let me = || Test::asker(name("id"));
        let since = || Test::new(name("since"), Comparison::More, &Value::Int64(5)).unwrap();
        for (pattern, says, own, ends) in [
            (
                "(a:User)-[f:FOLLOWS]->(b:User)",
                "a.id = MSG_CALLER()",
                vec![],
                [end("User", vec![me()]), end("User", vec![])],
            ),
            (
                "()<-[f:FOLLOWS]-(b:Bot)",
                "b.id = MSG_CALLER() AND f.since > 5",
                vec![since()],
                [end("Bot", vec![me()]), None],
            ),
        ] {
            let permits = permits(&format!(
                "DELETE ON GRAPH CURRENT_GRAPH EDGES FOLLOWS FOR {pattern} WHERE {says}"
            ));
            let permit = Permit::new(Selected::Edges(name("FOLLOWS")), Right::Delete);
            let when = Proviso::between(own, ends).unwrap();
            assert_eq!(permits, [permit.when(when).unwrap()], "{pattern}");
        }
    }

    #[test]
    fn the_names_to_write_by_are_told_of_a_grant() {
        let person = Named::NodeLabel(name("Person"));
        let knows = Named::EdgeLabel(name("KNOWS"));
        let age = Named::Property(name("age"));
        let no = Named::Property(name("no"));
        for (text, names) in [
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {age, no} TO PUBLIC",
                vec![],
            ),
            (
                "GRANT CREATE ON GRAPH CURRENT_GRAPH NODES Person {age, no} TO PUBLIC",
                vec![person, age.clone(), no.clone()],
            ),
            (
                "GRANT UPDATE ON GRAPH CURRENT_GRAPH EDGES KNOWS {age, no} TO PUBLIC",
                vec![knows.clone(), age, no],
            ),
            (
                "GRANT DELETE ON GRAPH CURRENT_GRAPH EDGES KNOWS TO PUBLIC",
                vec![knows],
            ),
            (
                "REVOKE CREATE ON GRAPH CURRENT_GRAPH NODES Person FROM PUBLIC",
                vec![],
            ),
        ] {
            assert_eq!(granting(text).names(), names, "{text}");
        }
    }

    /// What the first of `text` permits of `of`, that it is seen, is `when`.
    fn is_so_when(text: &str, of: Selected, when: Proviso) {
        let expected = Permit::new(of, Right::See).when(when).unwrap();
        assert_eq!(permits(text), [expected], "{text}");
    }

    #[test]
    fn a_condition_is_all_that_it_says() {
        let test = |property, comparison, value| {
            Test::new(name(property), comparison, &Value::Int64(value)).unwrap()
        };
        let post = || Selected::Nodes(name("Post"));
        let own = vec![
            test("likes", Comparison::AtLeast, 3),
            Test::asker(name("owner")),
        ];
        is_so_when(
            "MATCH ON GRAPH CURRENT_GRAPH NODES Post \
             FOR (p:Post) WHERE p.likes >= 3 AND p.owner = MSG_CALLER()",
            post(),
            Proviso::new(own, None).unwrap(),
        );
        for (hops, headings) in [
            ("(p)-[:IN]->(r:Room)-[:OF]->(t:Team)", [Heading::Onward; 2]),
            (
                "(p)<-[:IN]-(r:Room)-[:OF]-(t:Team)",
                [Heading::Backward, Heading::Either],
            ),
        ] {
            let legs = [("IN", "Room"), ("OF", "Team")].into_iter().zip(headings);
            let legs = legs.map(|((edge, to), heading)| Leg {
                edge: name(edge),
                heading,
                to: name(to),
            });
            let last = vec![test("size", Comparison::Unequal, 1)];
            let trail = Trail::new(legs.collect(), last).unwrap();
            let few = vec![test("likes", Comparison::Less, 9)];
            is_so_when(
                &format!(
                    "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) \
                     WHERE p.likes < 9 AND EXISTS {{ {hops} WHERE t.size <> 1 }}"
                ),
                post(),
                Proviso::new(few, Some(trail)).unwrap(),
            );
        }
        let since = vec![test("since", Comparison::More, 2020)];
        is_so_when(
            "TRAVERSE ON GRAPH CURRENT_GRAPH EDGES KNOWS \
             FOR ()-[k:KNOWS]->() WHERE k.since > 2020",
            Selected::Edges(name("KNOWS")),
            Proviso::new(since, None).unwrap(),
        );
    }

    #[test]
    fn each_property_is_read_on_the_same_condition() {
        let permits =
            permits("READ ON GRAPH CURRENT_GRAPH NODES P {a, b} FOR (p:P) WHERE p.c <= 1");
        let when = Test::new(name("c"), Comparison::AtMost, &Value::Int64(1)).unwrap();
        let when = Proviso::new(vec![when], None).unwrap();
        let expected = ["a", "b"].map(|property| {
            let right = Right::Read(Extent::Property(name(property)));
            let permit = Permit::new(Selected::Nodes(name("P")), right);
            permit.when(when.clone()).unwrap()
        });
        assert_eq!(permits, expected);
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
                "MATCH ON GRAPH CURRENT_GRAPH NODES P FOR (p:Q) WHERE p.a = 1",
                "another label",
            ),
            (
                "MATCH ON GRAPH CURRENT_GRAPH NODES * FOR (p:Q) WHERE p.a = 1",
                "another label",
            ),
            (
                "READ ON GRAPH CURRENT_GRAPH EDGES K FOR ()-[e:K]->() WHERE e.a = 1",
                "cannot have this condition",
            ),
            (
                "MATCH ON GRAPH CURRENT_GRAPH NODES P FOR (p:P) WHERE p.a < MSG_CALLER()",
                "MSG_CALLER",
            ),
            (
                "MATCH ON GRAPH CURRENT_GRAPH EDGES K FOR (k:K) WHERE k.a = 1",
                "another label",
            ),
            (
                "TRAVERSE OUTGOING ON GRAPH CURRENT_GRAPH EDGES *",
                "one direction",
            ),
            (
                "TRAVERSE ON GRAPH CURRENT_GRAPH NODES *",
                "TRAVERSE of nodes",
            ),
            (
                "MATCH ON GRAPH CURRENT_GRAPH EDGES K FOR (a:A)-[e:K]->() WHERE a.b = 1",
                "cannot have this condition",
            ),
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
