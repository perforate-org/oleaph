//! What kind of failure left a query without an answer.

use std::convert::Infallible;

use oleaph_graph::{Failure, Refusal};

use crate::catalog::Unnamed;
use crate::catalog::table::rules::Why;
use crate::parsed::Unfit;
use crate::query::statement::{Misread, Missing};
use crate::run::Broken;
use crate::run::fault::Fault;

/// What kind of failure left a query without an answer, for a program to tell
/// apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cause {
    /// It is not valid, or not supported.
    Unfit,
    /// Another node or edge, or name, has what only one may have.
    Taken,
    /// A node is not there.
    Missing,
    /// What the graph keeps there, or is to by a table, is of another type.
    Mistyped,
    /// It does not keep to what is declared, or asked of what is to be added.
    Undeclared,
    /// The graph, or a part of it, holds no more.
    Full,
    /// It came to nothing over the values it found, or to too much.
    Failed,
    /// Who asks may not.
    Refused,
    /// The graph is not as it should be.
    Damaged,
}

impl From<&Unfit> for Cause {
    fn from(_unfit: &Unfit) -> Self {
        Self::Unfit
    }
}

impl From<&Misread> for Cause {
    fn from(_misread: &Misread) -> Self {
        Self::Unfit
    }
}

impl From<&Missing> for Cause {
    fn from(_missing: &Missing) -> Self {
        Self::Missing
    }
}

impl From<&Unnamed> for Cause {
    fn from(unnamed: &Unnamed) -> Self {
        match unnamed {
            Unnamed::Taken { .. } => Self::Taken,
            Unnamed::Full => Self::Full,
            Unnamed::Reserved(_) => Self::Unfit,
        }
    }
}

impl From<&Why> for Cause {
    fn from(why: &Why) -> Self {
        match why {
            Why::Value(..) | Why::Unlabelled(_) => Self::Mistyped,
            Why::Null(_)
            | Why::Fixed(_)
            | Why::Undeclared(_)
            | Why::Ends
            | Why::Unmatched(_)
            | Why::Named(_)
            | Why::Unmet(_)
            | Why::Leaving
            | Why::Kept => Self::Undeclared,
        }
    }
}

impl From<&Refusal> for Cause {
    fn from(refusal: &Refusal) -> Self {
        match refusal {
            Refusal::Unheld(_) | Refusal::Ghost(_) => Self::Missing,
            Refusal::ReservedLabel | Refusal::ReservedProperty => Self::Unfit,
            Refusal::Failed { failure, .. } => match failure {
                Failure::Missing => Self::Missing,
                Failure::Mistyped => Self::Mistyped,
                Failure::Full => Self::Full,
                Failure::Damaged => Self::Damaged,
                Failure::Declined | _ => Self::Refused,
            },
            Refusal::Held(_)
            | Refusal::Absent
            | Refusal::Scattered(_)
            | Refusal::Crowded(_)
            | _ => Self::Refused,
        }
    }
}

impl Broken<Infallible> {
    /// The same of a graph that may be impossible to read, as this one never
    /// was.
    #[must_use]
    pub fn anywhere<E>(self) -> Broken<E> {
        match self {
            Self::Unread(never) => match never {},
            Self::Graph(refusal) => Broken::Graph(refusal),
            Self::Fault(fault) => Broken::Fault(fault),
            Self::Unnumbered => Broken::Unnumbered,
            Self::Record(malformed) => Broken::Record(malformed),
            Self::TooMany => Broken::TooMany,
            Self::Lost => Broken::Lost,
            Self::Certain => Broken::Certain,
            Self::TooMuch => Broken::TooMuch,
            Self::Unheard => Broken::Unheard,
        }
    }
}

impl<E> Broken<E> {
    /// What kind of failure it is, `unread` telling that of a graph that could
    /// not be read.
    pub fn why(&self, unread: impl FnOnce(&E) -> Cause) -> Cause {
        match self {
            Self::Unread(error) => unread(error),
            Self::Graph(refusal) => refusal.into(),
            Self::Fault(Fault::Taken(_)) => Cause::Taken,
            Self::Fault(Fault::Breach(breach)) => Cause::from(&breach.why()),
            Self::Fault(Fault::Forbidden(_) | Fault::Unwitting) => Cause::Refused,
            Self::Fault(
                Fault::Cycle | Fault::Outside(_) | Fault::Domain(..) | Fault::Unfitting,
            ) => Cause::Undeclared,
            Self::Fault(_) | Self::TooMany | Self::Certain | Self::TooMuch | Self::Unheard => {
                Cause::Failed
            }
            Self::Unnumbered | Self::Record(_) | Self::Lost => Cause::Damaged,
        }
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql_eval::store::NotStored;
    use oleaph_codec::DecodeError;
    use oleaph_data::PropertyId;
    use oleaph_graph::{Failure, GlobalVertexId, Refusal, Vgp};

    use super::{Broken, Cause, Fault, Misread, Missing, Unfit, Unnamed, Why};
    use crate::catalog::permit::writable::Act;

    #[test]
    fn what_the_graph_refuses_has_a_cause() {
        let vgp = Vgp::new(1);
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let failed = |failure| Refusal::Failed { vgp, failure };
        for (refusal, cause) in [
            (Refusal::Unheld(vgp), Cause::Missing),
            (Refusal::Ghost(vertex), Cause::Missing),
            (failed(Failure::Missing), Cause::Missing),
            (failed(Failure::Mistyped), Cause::Mistyped),
            (failed(Failure::Full), Cause::Full),
            (failed(Failure::Damaged), Cause::Damaged),
            (failed(Failure::Declined), Cause::Refused),
            (Refusal::ReservedLabel, Cause::Unfit),
            (Refusal::ReservedProperty, Cause::Unfit),
            (Refusal::Crowded(vertex), Cause::Refused),
        ] {
            assert_eq!(Cause::from(&refusal), cause, "{refusal:?}");
            let broken = Broken::<()>::Graph(refusal);
            assert_eq!(broken.why(|()| Cause::Unfit), cause, "{refusal:?}");
        }
    }

    #[test]
    fn what_a_query_comes_to_has_a_cause() {
        for (broken, cause) in [
            (Broken::Unread(()), Cause::Full),
            (Fault::Taken(None).into(), Cause::Taken),
            (Fault::NotAList.into(), Cause::Failed),
            (Fault::Domain("d".into(), None).into(), Cause::Undeclared),
            (Fault::Forbidden(Act::Create).into(), Cause::Refused),
            (Fault::Unwitting.into(), Cause::Refused),
            (Fault::Unfitting.into(), Cause::Undeclared),
            (Broken::TooMany, Cause::Failed),
            (Broken::Certain, Cause::Failed),
            (Broken::Unheard, Cause::Failed),
            (Broken::Unnumbered, Cause::Damaged),
            (Broken::Lost, Cause::Damaged),
        ] {
            assert_eq!(broken.why(|()| Cause::Full), cause, "{broken:?}");
        }
    }

    #[test]
    fn what_does_not_keep_to_a_table_has_a_cause() {
        let property = PropertyId::new(1);
        for (why, cause) in [
            (Why::Value(property, NotStored::Mistyped), Cause::Mistyped),
            (Why::Unlabelled(property), Cause::Mistyped),
            (Why::Null(property), Cause::Undeclared),
            (Why::Fixed(property), Cause::Undeclared),
            (Why::Undeclared(property), Cause::Undeclared),
            (Why::Ends, Cause::Undeclared),
            (Why::Leaving, Cause::Undeclared),
            (Why::Kept, Cause::Undeclared),
            (Why::Unmet(0), Cause::Undeclared),
        ] {
            assert_eq!(Cause::from(&why), cause, "{why:?}");
        }
    }

    #[test]
    fn what_cannot_be_asked_has_a_cause() {
        let taken = Unnamed::Taken {
            number: 1,
            name: "a".parse().unwrap(),
        };
        assert_eq!(Cause::from(&taken), Cause::Taken);
        assert_eq!(Cause::from(&Unnamed::Full), Cause::Full);
        assert_eq!(Cause::from(&Unnamed::Reserved(1)), Cause::Unfit);
        assert_eq!(Cause::from(&Missing), Cause::Missing);
        let misread = Misread::Frame(DecodeError::Invalid);
        assert_eq!(Cause::from(&misread), Cause::Unfit);
        let unfit: Unfit = crate::Parsed::gql("nonsense").unwrap_err();
        assert_eq!(Cause::from(&unfit), Cause::Unfit);
    }
}
