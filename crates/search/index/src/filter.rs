//! Conditions a search keeps to.

mod parse;

use std::ops::Not;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;

use crate::facts::{Field, TermSpan};
pub use parse::{BadFilter, MAX_FILTER_BYTES, Misread, read_filter};

/// A condition on the named fields of documents, as in a `WHERE`: a search
/// that keeps to it finds only passages of documents it is true of.
///
/// It is true, false or unknown of a document, as in SQL: a field that is
/// absent, null, or of a kind other than what it is compared with makes a
/// comparison unknown, and so its negation too. A field that is an array
/// compares as any of its entries does, and its negation as none of them.
#[derive(Debug, Clone)]
pub struct Filter(Test);

/// What a [`Filter`] asks.
#[derive(Debug, Clone)]
pub(crate) enum Test {
    /// Whether the document has a fact in the first span: false where it has
    /// none but one in the second, or whatever it has when there is no
    /// second.
    Fact(TermSpan, Option<TermSpan>),
    Not(Box<Self>),
    Both(Box<[Self; 2]>),
    Either(Box<[Self; 2]>),
}

/// Why there is no such condition: the value compared with is of a kind that
/// has no order, or is not finite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a value that has no order cannot be compared with")]
#[non_exhaustive]
pub struct Unordered;

impl Filter {
    /// That `field` compares with `value` as `op` says.
    ///
    /// # Errors
    ///
    /// `value` is of a kind that has no order: a list, or a boolean that
    /// something is to be less or greater than.
    pub fn compare(field: &str, op: CmpOp, value: &Value) -> Result<Self, Unordered> {
        let Some(field) = Field::new(field) else {
            return Ok(Self::unknown());
        };
        let holds = match op {
            CmpOp::Eq | CmpOp::Ne => field.equal(value),
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => field.ordered(op, value),
        };
        let among = field.comparable(value).ok_or(Unordered)?;
        let is = Self(Test::Fact(holds.ok_or(Unordered)?, Some(among)));
        Ok(if op == CmpOp::Ne { !is } else { is })
    }

    /// That `field` is a text that begins with `prefix`.
    #[must_use]
    pub fn starts_with(field: &str, prefix: &str) -> Self {
        let spans = Field::new(field)
            .and_then(|field| Some((field.beginning(prefix)?, field.beginning("")?)));
        spans.map_or_else(Self::unknown, |(holds, among)| {
            Self(Test::Fact(holds, Some(among)))
        })
    }

    /// That the document has `field`, and it is not null.
    #[must_use]
    pub fn exists(field: &str) -> Self {
        let holds = Field::new(field).map_or_else(TermSpan::default, |field| field.all());
        Self(Test::Fact(holds, None))
    }

    /// That both this and `other` hold.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self(Test::Both(Box::new([self.0, other.0])))
    }

    /// That this or `other` holds.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self(Test::Either(Box::new([self.0, other.0])))
    }

    /// One that is unknown of every document.
    fn unknown() -> Self {
        Self(Test::Fact(TermSpan::default(), Some(TermSpan::default())))
    }

    pub(crate) const fn test(&self) -> &Test {
        &self.0
    }
}

/// That it is false: not merely unknown.
impl Not for Filter {
    type Output = Self;

    fn not(self) -> Self {
        Self(Test::Not(Box::new(self.0)))
    }
}
