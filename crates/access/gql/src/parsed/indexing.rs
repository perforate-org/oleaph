//! The statements that make and drop indexes.

use leaph_gql::ast::{CreateIndex, DropIndex, IndexKind, IndexStatement, IndexedElements};
use leaph_gql::parser;

use super::Unfit;
use crate::catalog::index::Sharing;
use crate::catalog::name::{BadName, Name};
use crate::plan::lower::Refused;

/// What is to become of an index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "one comes or goes")]
pub enum IndexChange {
    /// There is to be one of the vertices with a label, by a property.
    Make {
        /// What it is called.
        name: Name,
        /// The label.
        label: Name,
        /// The property.
        property: Name,
        /// How many vertices may have one value.
        sharing: Sharing,
        /// What if there is one already.
        otherwise: Otherwise,
    },
    /// There is to be none any more.
    Drop {
        /// What it is called.
        name: Name,
        /// How many vertices may have one value, which tells an index from
        /// a constraint.
        sharing: Sharing,
        /// What if there is none.
        otherwise: Otherwise,
    },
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
            let IndexedElements::Nodes { label } = elements else {
                return Err(refuse("an index of edges"));
            };
            let [property] = property.as_slice() else {
                return Err(refuse("an index of what lies in a record"));
            };
            Ok(IndexChange::Make {
                name: named(&name)?,
                label: named(&label)?,
                property: named(property)?,
                sharing: sharing(kind),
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
            sharing: sharing(kind),
            otherwise: if if_exists {
                Otherwise::Holds
            } else {
                Otherwise::Fails
            },
        }),
    }
}

fn named(name: &str) -> Result<Name, Refused> {
    Name::new(name).map_err(|error: BadName| Refused::Unsupported(error.to_string()))
}

const fn sharing(kind: IndexKind) -> Sharing {
    match kind {
        IndexKind::Index => Sharing::Many,
        IndexKind::Unique => Sharing::One,
    }
}

#[cfg(test)]
mod tests {
    use super::{IndexChange, Otherwise, Sharing};
    use crate::parsed::{Parsed, Unfit};

    fn changes(text: &str) -> Vec<IndexChange> {
        match Parsed::of(text) {
            Err(Unfit::Indexing(changes)) => changes,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn a_text_may_change_indexes() {
        let name = |text: &str| text.parse().unwrap();
        let text = "CREATE INDEX i FOR (n:L) ON (n.p) \
                    NEXT CREATE CONSTRAINT c IF NOT EXISTS FOR (n:L) REQUIRE n.q IS UNIQUE \
                    NEXT DROP INDEX i IF EXISTS NEXT DROP CONSTRAINT c";
        let make = |called, property, sharing, otherwise| IndexChange::Make {
            name: name(called),
            label: name("L"),
            property: name(property),
            sharing,
            otherwise,
        };
        let drop = |called, sharing, otherwise| IndexChange::Drop {
            name: name(called),
            sharing,
            otherwise,
        };
        let wanted = [
            make("i", "p", Sharing::Many, Otherwise::Fails),
            make("c", "q", Sharing::One, Otherwise::Holds),
            drop("i", Sharing::Many, Otherwise::Holds),
            drop("c", Sharing::One, Otherwise::Fails),
        ];
        assert_eq!(changes(text), wanted);
    }

    #[test]
    fn some_indexes_are_not_there_yet() {
        for text in [
            "CREATE INDEX i FOR ()-[e:L]->() ON (e.p)",
            "CREATE INDEX i FOR (n:L) ON (n.p.q)",
        ] {
            let parsed = Parsed::of(text);
            assert!(matches!(parsed, Err(Unfit::Refused(_))), "{text}");
        }
        let wrong = Parsed::of("CREATE INDEX i FOR (n) ON (n.p)");
        assert!(matches!(wrong, Err(Unfit::Invalid(_))), "{wrong:?}");
    }
}
