//! The statements that make and drop indexes.

use leaph_gql::ast::{CreateIndex, DropIndex, IndexKind, IndexStatement, IndexedElements};
use leaph_gql::parser;
use leaph_gql::types::EdgeDirection;

use super::Unfit;
use crate::catalog::index::by::{Direction, Nulls, Sorted};
use crate::catalog::index::part::Part;
use crate::catalog::index::{Carriers, End, Finds, Sharing};
use crate::catalog::name::{BadName, Name};
use crate::catalog::source::Clause;
use crate::catalog::{Catalog, Named};
use crate::plan::lower::Refused;

/// What is to become of an index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "one comes or goes")]
pub enum IndexChange {
    /// There is to be one of what carries a label, by some properties or what is
    /// computed of them.
    Make {
        /// What it is called.
        name: Name,
        /// The label, and what carries it.
        of: Labeled,
        /// What it goes by, the first first.
        by: Vec<Wanted>,
        /// Those that it is to keep besides ([`By::beside`](crate::By::beside)).
        beside: Vec<Name>,
        /// Only what this is true of, if anything.
        only: Option<Clause>,
        /// What it is to find them by.
        finds: Finds,
        /// What if there is one already.
        otherwise: Otherwise,
    },
    /// There is to be none any more.
    Drop {
        /// What it is called.
        name: Name,
        /// What it finds them by, where that tells an index from a constraint
        /// or one of words.
        finds: Option<Finds>,
        /// What if there is none.
        otherwise: Otherwise,
    },
}

/// Something that an index is to go by.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is kept, or computed")]
pub enum Key {
    /// What is kept under the property of this name.
    Property(Name),
    /// What something comes to for the properties that it reads.
    Computed(Clause),
}

/// What an index is to go by, as [`Sorted`] says it by numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says no more than the other")]
pub struct Wanted {
    /// What it is.
    pub key: Key,
    /// Which way round it is to be read.
    pub direction: Direction,
    /// Where what has none comes.
    pub nulls: Nulls,
}

impl Wanted {
    /// It by the number that `catalog` has for it, if there is one.
    #[must_use]
    pub fn sorted(&self, catalog: &Catalog) -> Option<Sorted<Part>> {
        Some(Sorted {
            part: match &self.key {
                Key::Property(name) => Part::Property(catalog.property(name)?),
                Key::Computed(clause) => Part::Computed(clause.clone()),
            },
            direction: self.direction,
            nulls: self.nulls,
        })
    }
}

/// A label by its name, and what carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Labeled {
    /// Vertices.
    Nodes(Name),
    /// Edges.
    Edges(Name),
    /// The edges of each vertex that is this end of them, by themselves.
    EdgesAt(End, Name),
}

impl Labeled {
    /// The name, among those of its kind.
    #[must_use]
    pub fn named(&self) -> Named {
        match self {
            Self::Nodes(label) => Named::NodeLabel(label.clone()),
            Self::Edges(label) | Self::EdgesAt(_, label) => Named::EdgeLabel(label.clone()),
        }
    }

    /// What carries the label, by its number in `catalog`, if it has one.
    #[must_use]
    pub fn carriers(&self, catalog: &Catalog) -> Option<Carriers> {
        match self {
            Self::Nodes(label) => catalog.node_label(label).map(Carriers::Nodes),
            Self::Edges(label) => catalog.edge_label(label).map(Carriers::Edges),
            Self::EdgesAt(end, label) => {
                let label = catalog.edge_label(label)?;
                Some(Carriers::EdgesAt(*end, label))
            }
        }
    }
}

/// What becomes of the references that need what is to go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Dependents {
    /// They are in its way.
    Hold,
    /// They go first.
    Go,
}

/// What a change comes to that has nothing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is an error, or none")]
pub enum Otherwise {
    /// An error.
    Fails,
    /// Nothing.
    Holds,
}

/// The changes of indexes that `text` asks for, one after another; `None`
/// when it is of something else.
pub(super) fn changes(text: &str) -> Option<Result<Vec<IndexChange>, Unfit>> {
    let statements = match parser::parse_index_statements(text)? {
        Ok(statements) => statements.into_iter(),
        Err(error) => return Some(Err(error.into())),
    };
    Some(statements.map(|statement| Ok(change(statement)?)).collect())
}

fn change(statement: IndexStatement) -> Result<IndexChange, Refused> {
    let refuse = |what: &str| Refused::Unsupported(what.to_owned());
    match statement {
        IndexStatement::Create(CreateIndex {
            kind,
            name,
            if_not_exists,
            elements,
            property,
            ..
        }) => {
            let of = match elements {
                IndexedElements::Nodes { label } => Labeled::Nodes(named(&label)?),
                // It finds an edge whichever way a query goes along it.
                IndexedElements::Edges { label, .. } => Labeled::Edges(named(&label)?),
                IndexedElements::EdgesOfNode { label, direction } => {
                    let end = match direction {
                        EdgeDirection::PointingRight => End::From,
                        EdgeDirection::PointingLeft => End::To,
                        EdgeDirection::Undirected
                        | EdgeDirection::LeftOrUndirected
                        | EdgeDirection::UndirectedOrRight
                        | EdgeDirection::LeftOrRight
                        | EdgeDirection::AnyDirection => {
                            return Err(refuse("an index of the edges of each node either way"));
                        }
                    };
                    Labeled::EdgesAt(end, named(&label)?)
                }
            };
            let [property] = property.as_slice() else {
                return Err(refuse("an index of what lies in a record"));
            };
            Ok(IndexChange::Make {
                name: named(&name)?,
                of,
                by: vec![Wanted {
                    key: Key::Property(named(property)?),
                    direction: Direction::Ascending,
                    nulls: Nulls::Last,
                }],
                beside: Vec::new(),
                only: None,
                finds: finds(kind),
                otherwise: if if_not_exists {
                    Otherwise::Holds
                } else {
                    Otherwise::Fails
                },
            })
        }
        IndexStatement::Drop(DropIndex {
            kind,
            name,
            if_exists,
            ..
        }) => Ok(IndexChange::Drop {
            name: named(&name)?,
            finds: Some(finds(kind)),
            otherwise: if if_exists {
                Otherwise::Holds
            } else {
                Otherwise::Fails
            },
        }),
    }
}

/// The name that `name` is.
pub(super) fn named(name: &str) -> Result<Name, Refused> {
    Name::new(name).map_err(|error: BadName| Refused::Unsupported(error.to_string()))
}

const fn finds(kind: IndexKind) -> Finds {
    match kind {
        IndexKind::Index => Finds::Values(Sharing::Many),
        IndexKind::Unique => Finds::Values(Sharing::One),
        IndexKind::Text => Finds::Words,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Direction, End, Finds, IndexChange, Key, Labeled, Name, Nulls, Otherwise, Sharing, Wanted,
    };
    use crate::catalog::Catalog;
    use crate::catalog::index::Carriers;
    use crate::parsed::{Parsed, Unfit};

    fn changes(text: &str) -> Vec<IndexChange> {
        match Parsed::gql(text) {
            Err(Unfit::Indexing(changes)) => changes,
            other => panic!("{text}: {other:?}"),
        }
    }

    const MANY: Finds = Finds::Values(Sharing::Many);
    const ONE: Finds = Finds::Values(Sharing::One);

    #[test]
    fn a_text_may_change_indexes() {
        let name = |text: &str| text.parse().unwrap();
        let text = "CREATE INDEX i FOR (n:L) ON (n.p) \
                    NEXT CREATE CONSTRAINT c IF NOT EXISTS FOR (n:L) REQUIRE n.q IS UNIQUE \
                    NEXT CREATE INDEX e FOR ()<-[e:L]-() ON (e.p) \
                    NEXT CREATE INDEX o FOR (u)-[e:L]->() ON (u, e.p) \
                    NEXT CREATE INDEX t FOR (u)<-[e:L]-() ON (u, e.p) \
                    NEXT CREATE TEXT INDEX w FOR (n:L) ON (n.p) \
                    NEXT DROP INDEX i IF EXISTS NEXT DROP CONSTRAINT c \
                    NEXT DROP TEXT INDEX w";
        let nodes = Labeled::Nodes(name("L"));
        let make = |called, of: &Labeled, property, finds, otherwise| IndexChange::Make {
            name: name(called),
            of: of.clone(),
            by: vec![Wanted {
                key: Key::Property(name(property)),
                direction: Direction::Ascending,
                nulls: Nulls::Last,
            }],
            beside: Vec::new(),
            only: None,
            finds,
            otherwise,
        };
        let edges = |called, of: &Labeled| make(called, of, "p", MANY, Otherwise::Fails);
        let drop = |called, finds, otherwise| IndexChange::Drop {
            name: name(called),
            finds: Some(finds),
            otherwise,
        };
        let wanted = [
            make("i", &nodes, "p", MANY, Otherwise::Fails),
            make("c", &nodes, "q", ONE, Otherwise::Holds),
            edges("e", &Labeled::Edges(name("L"))),
            edges("o", &Labeled::EdgesAt(End::From, name("L"))),
            edges("t", &Labeled::EdgesAt(End::To, name("L"))),
            make("w", &nodes, "p", Finds::Words, Otherwise::Fails),
            drop("i", MANY, Otherwise::Holds),
            drop("c", ONE, Otherwise::Fails),
            drop("w", Finds::Words, Otherwise::Fails),
        ];
        assert_eq!(changes(text), wanted);
    }

    #[test]
    fn what_an_index_is_of_goes_by_the_numbers_of_a_catalog() {
        let labels: [Name; 2] = ["L", "M"].map(|label| label.parse().unwrap());
        let [node, edge] = [Labeled::Nodes, Labeled::Edges];
        let named = [node(labels[0].clone()), edge(labels[1].clone())];
        let catalog = Catalog::default().learn(&named.each_ref().map(Labeled::named));
        let catalog = catalog.unwrap();
        let nodes = catalog.node_label(&labels[0]).map(Carriers::Nodes);
        let edges = catalog.edge_label(&labels[1]).map(Carriers::Edges);
        assert!(nodes.is_some() && edges.is_some());
        assert_eq!(
            named.each_ref().map(|of| of.carriers(&catalog)),
            [nodes, edges]
        );
        assert_eq!(edge(labels[0].clone()).carriers(&catalog), None);
    }

    #[test]
    fn some_indexes_are_not_there_yet() {
        for text in [
            "CREATE INDEX i FOR (n)-[e:L]->() ON (n, e.p.q)",
            "CREATE INDEX i FOR (n:L) ON (n.p.q)",
        ] {
            let parsed = Parsed::gql(text);
            assert!(matches!(parsed, Err(Unfit::Refused(_))), "{text}");
        }
        let wrong = Parsed::gql("CREATE INDEX i FOR (n) ON (n.p)");
        assert!(matches!(wrong, Err(Unfit::Invalid(_))), "{wrong:?}");
    }
}
