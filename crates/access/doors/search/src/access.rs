//! Who may ask what.

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};
use std::time::SystemTime;

use hyper::HeaderMap;
use hyper::header::AUTHORIZATION;
use oleaph_index::{BadFilter, Filter, read_filter};

use crate::asked::{Asked, is_local};
use crate::grant::{Grant, Right, Terms};
use crate::key::{Key, KeyId, Limits, Names, Shown};
use crate::name::IndexName;

/// Whom a server answers.
#[derive(Debug)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a server asks for keys or does not"
)]
pub enum Access {
    /// Every program on the machine itself, and no page in its browser.
    Local,
    /// Whoever shows a key, web pages of every origin among them: at first
    /// this one, which may do everything, and then those made with it.
    Keyed(Key),
}

/// Why a request is turned away.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Barred {
    #[error("requests from web pages, and to another host than this machine, are not answered")]
    Elsewhere,
    #[error("a key is asked for, in the header Authorization: Bearer <key>")]
    Keyless,
    #[error("this key is not known, was changed, or has ended")]
    Unknown,
    #[error("this key is not for that")]
    Unallowed,
    #[error("this key finds nothing: its filter, {0}")]
    Filter(#[from] BadFilter),
    #[error("this server asks for no keys")]
    NoKeys,
}

/// Whom a server answers, with the keys it knows.
#[derive(Debug)]
pub(crate) enum Gate {
    Local,
    Keyed(Keys),
}

/// The keys a server knows.
#[derive(Debug)]
pub(crate) struct Keys {
    /// That of the key the server was started with, which none removes.
    first: Grant,
    made: RwLock<BTreeMap<KeyId, Grant>>,
}

/// What whoever sent a request may do.
#[derive(Debug)]
pub(crate) struct Pass {
    terms: Terms,
    /// What the key was narrowed by.
    limits: Vec<Limits>,
}

impl Gate {
    /// That of `access`, which knows the keys of `grants` too.
    pub(crate) fn new(access: &Access, grants: Vec<Grant>) -> Self {
        match access {
            Access::Local => Self::Local,
            Access::Keyed(key) => {
                let made = grants.into_iter().map(|grant| (grant.id().clone(), grant));
                Self::Keyed(Keys {
                    first: Grant::new(key, Terms::all()),
                    made: RwLock::new(made.collect()),
                })
            }
        }
    }

    /// What whoever sent `headers` may do.
    pub(crate) fn pass(&self, headers: &HeaderMap) -> Result<Pass, Barred> {
        match self {
            Self::Local if is_local(headers) => Ok(Pass {
                terms: Terms::all(),
                limits: Vec::new(),
            }),
            Self::Local => Err(Barred::Elsewhere),
            Self::Keyed(keys) => keys.pass(headers, now()),
        }
    }

    /// The keys it knows, if it asks for any.
    pub(crate) const fn keys(&self) -> Result<&Keys, Barred> {
        match self {
            Self::Local => Err(Barred::NoKeys),
            Self::Keyed(keys) => Ok(keys),
        }
    }
}

/// The seconds since 1970.
fn now() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    // On a machine that knows no time, no key that ends holds.
    since.map_or(u64::MAX, |since| since.as_secs())
}

impl Keys {
    /// What the key in `headers` lets its holder do at `now`.
    fn pass(&self, headers: &HeaderMap, now: u64) -> Result<Pass, Barred> {
        let shown = headers.get(AUTHORIZATION).ok_or(Barred::Keyless)?;
        let shown = shown.to_str().ok().and_then(bearer);
        let shown = Shown::read(shown.ok_or(Barred::Keyless)?).ok_or(Barred::Unknown)?;
        let grant = self.grant(shown.id()).ok_or(Barred::Unknown)?;
        let limits = shown.opens(grant.lock()).ok_or(Barred::Unknown)?;
        let terms = grant.terms().clone();
        let mut ends = limits.iter().map(Limits::expires).chain([terms.expires()]);
        if ends.any(|end| end.is_some_and(|end| end <= now)) {
            return Err(Barred::Unknown);
        }
        Ok(Pass { terms, limits })
    }

    fn grant(&self, id: &KeyId) -> Option<Grant> {
        if id == self.first.id() {
            return Some(self.first.clone());
        }
        let made = self.made.read().unwrap_or_else(PoisonError::into_inner);
        made.get(id).cloned()
    }

    /// Those that were made, by their ids.
    pub(crate) fn made(&self) -> Vec<Grant> {
        let made = self.made.read().unwrap_or_else(PoisonError::into_inner);
        made.values().cloned().collect()
    }

    pub(crate) fn has(&self, id: &KeyId) -> bool {
        let made = self.made.read().unwrap_or_else(PoisonError::into_inner);
        made.contains_key(id)
    }

    pub(crate) fn add(&self, grant: Grant) {
        let mut made = self.made.write().unwrap_or_else(PoisonError::into_inner);
        let _none = made.insert(grant.id().clone(), grant);
    }

    pub(crate) fn forget(&self, id: &KeyId) {
        let mut made = self.made.write().unwrap_or_else(PoisonError::into_inner);
        let _forgotten = made.remove(id);
    }
}

/// The token of the credentials `text`, if they are of the scheme Bearer.
fn bearer(text: &str) -> Option<&str> {
    let (scheme, token) = text.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim_matches(' '))
}

impl Pass {
    /// `asked`, as far as its holder may ask it.
    pub(crate) fn admit(self, asked: Asked) -> Result<Asked, Barred> {
        let (right, indexes) = asked.needs();
        let has_right = right.is_none_or(|right| self.allows(right));
        if !has_right || !indexes.into_iter().all(|index| self.sees(index)) {
            return Err(Barred::Unallowed);
        }
        match asked {
            Asked::Names(_) => Ok(Asked::Names(self.indexes().cloned().collect())),
            Asked::Search(search) => Ok(Asked::Search(search.among(&self.filters()?))),
            Asked::Searches(searches) => {
                let filters = self.filters()?;
                let searches = searches.into_iter().map(|search| search.among(&filters));
                Ok(Asked::Searches(searches.collect()))
            }
            Asked::Health
            | Asked::Drop(_)
            | Asked::Put(..)
            | Asked::Get(..)
            | Asked::Remove(..)
            | Asked::Sources
            | Asked::Keys
            | Asked::Make(_)
            | Asked::Forget(_) => Ok(asked),
        }
    }

    /// Whether it lets its holder do what takes `right`: a narrowed key only
    /// searches.
    fn allows(&self, right: Right) -> bool {
        self.terms.allow(right) && (self.limits.is_empty() || right == Right::Search)
    }

    /// What holds of every document it finds.
    fn filters(&self) -> Result<Vec<Filter>, BadFilter> {
        let filters = self.limits.iter().filter_map(Limits::filter);
        filters.map(read_filter).collect()
    }

    /// The names an index has to be among, each of them.
    fn indexes(&self) -> impl Iterator<Item = &Names> {
        let limits = self.limits.iter().filter_map(Limits::indexes);
        std::iter::once(self.terms.indexes()).chain(limits)
    }

    fn sees(&self, index: &IndexName) -> bool {
        self.indexes().all(|names| names.has(index))
    }
}

#[cfg(test)]
mod tests {
    use hyper::HeaderMap;
    use hyper::header::AUTHORIZATION;
    use serde_json::json;

    use super::{Access, Barred, Gate, Grant, Key, bearer};
    use crate::key::tests::narrowed;

    #[test]
    fn a_key_holds_until_it_ends() {
        let key = Key::of(([1; 8], [1; 32]));
        let made = Key::of(([2; 8], [2; 32]));
        let terms = json!({"rights": ["search"], "expires": 100});
        let grant = Grant::new(&made, serde_json::from_value(terms).unwrap());
        let gate = Gate::new(&Access::Keyed(key.clone()), vec![grant]);
        let is_let_in = |shown: &str, now| {
            let mut headers = HeaderMap::new();
            let _none = headers.insert(AUTHORIZATION, format!("Bearer {shown}").parse().unwrap());
            match gate.keys().unwrap().pass(&headers, now) {
                Ok(_) => true,
                Err(Barred::Unknown) => false,
                Err(barred) => panic!("{barred}"),
            }
        };
        let made = made.to_string();
        assert!(is_let_in(&made, 99) && !is_let_in(&made, 100));
        let sooner = narrowed(&made, r#"{"expires": 50}"#);
        assert!(is_let_in(&sooner, 49) && !is_let_in(&sooner, 50));
        let later = narrowed(&made, r#"{"expires": 500}"#);
        assert!(
            !is_let_in(&later, 100),
            "no key outlives what it is made of"
        );
        assert!(
            is_let_in(&key.to_string(), u64::MAX),
            "the first never ends"
        );
    }

    #[test]
    fn the_scheme_is_bearer_however_written() {
        assert_eq!(bearer("Bearer a"), Some("a"));
        assert_eq!(bearer("bearer  a"), Some("a"));
        assert_eq!(bearer("Basic a"), None);
        assert_eq!(bearer("a"), None);
    }
}
