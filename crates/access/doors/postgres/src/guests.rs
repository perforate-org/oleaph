//! Who is let in, and to what.

use std::collections::BTreeSet;

use oleaph_crypto::Principal;

/// The user as whom a client connects that says of nobody that it is them.
pub(crate) const PUBLIC: &str = "public";

/// Whom a server lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Guests {
    /// Whoever connects, by any name, to read and change everything: for a
    /// network that only those reach who may.
    Anyone,
    /// Those who show who they are, and whoever is let at what is open.
    Known(Known),
}

/// Whom a server knows, and what it lets others at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    writers: BTreeSet<Principal>,
    open: BTreeSet<String>,
}

impl Known {
    /// The `writers` read and change every database. Others are let at
    /// those that are `open`, to see and do there what they were granted.
    #[must_use]
    pub const fn new(writers: BTreeSet<Principal>, open: BTreeSet<String>) -> Self {
        Self { writers, open }
    }

    /// What `who` may do with `database`, if anything: someone who showed
    /// who they are, or `None`, who did not.
    pub(crate) fn rights(&self, who: Option<Principal>, database: &str) -> Option<Rights> {
        if who.is_some_and(|who| self.writers.contains(&who)) {
            return Some(Rights::Whole);
        }
        self.open.contains(database).then_some(Rights::Granted(who))
    }
}

/// What a client may do with its database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rights {
    /// Read and change all of it.
    Whole,
    /// See and do what this principal was granted, or anyone was.
    Granted(Option<Principal>),
}

/// Who a client is, as it connects by a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct User<'a>(&'a str);

impl<'a> User<'a> {
    /// The one of `name`.
    pub(crate) const fn new(name: &'a str) -> Self {
        Self(name)
    }

    /// Whether it says of nobody that it is them.
    pub(crate) fn is_public(self) -> bool {
        self.0 == PUBLIC
    }

    /// Whether it says that it is `who`.
    pub(crate) fn is(self, who: &Principal) -> bool {
        self.0 == who.to_string()
    }
}
