//! What a line of text writes as one word: names that may hold anything, whose
//! code ran, and the services.

use std::fmt::{self, Write as _};

use oleaph_crypto::Principal;

use crate::job::number;
use crate::{Issuer, Service, Trigger};

const GITHUB: &str = "github";
const GITLAB: &str = "gitlab";
/// What stands where the name of a service does, for a machine with a key of
/// its own.
pub(crate) const KEY: &str = "key";
/// The rights to put a version next to the live one, and to make one live.
pub(crate) const CANDIDATE: &str = "candidate";
pub(crate) const LIVE: &str = "live";
const BRANCH: &str = "branch";
const TAG: &str = "tag";
const PULL_REQUEST: &str = "pr";
const MERGED: &str = "merged";

/// A name as a word: a space, a control character and `%` are written as `%`
/// and two digits for each of their bytes.
pub(crate) struct Word<'name>(&'name str);

impl<'name> Word<'name> {
    /// `name` as one.
    pub(crate) const fn of(name: &'name str) -> Self {
        Self(name)
    }
}

impl fmt::Display for Word<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.0.chars() {
            if c == '%' || c.is_whitespace() || c.is_control() {
                let mut bytes = [0; 4];
                let mut bytes = c.encode_utf8(&mut bytes).bytes();
                bytes.try_for_each(|byte| write!(f, "%{byte:02X}"))?;
            } else {
                f.write_char(c)?;
            }
        }
        Ok(())
    }
}

/// The name that `word` writes, when it is written as [`Word`] would.
pub(crate) fn name(word: &str) -> Option<String> {
    let mut parts = word.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let (digits, rest) = part.split_at_checked(2)?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        bytes.extend_from_slice(rest.as_bytes());
    }
    let name = String::from_utf8(bytes).ok()?;
    (Word(&name).to_string() == word).then_some(name)
}

/// An issuer as two words: `github|gitlab <url>`.
pub(crate) struct Issuing<'issuer>(&'issuer Issuer);

impl<'issuer> Issuing<'issuer> {
    /// `issuer` as those.
    pub(crate) const fn of(issuer: &'issuer Issuer) -> Self {
        Self(issuer)
    }
}

impl fmt::Display for Issuing<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let service = match self.0.service() {
            Service::GitHub => GITHUB,
            Service::GitLab => GITLAB,
        };
        write!(f, "{service} {}", self.0.url())
    }
}

/// The issuer that the two words write as [`Issuing`] does.
pub(crate) fn issuer(service: &str, url: &str) -> Option<Issuer> {
    let service = match service {
        GITHUB => Service::GitHub,
        GITLAB => Service::GitLab,
        _ => return None,
    };
    Issuer::new(url, service).ok()
}

/// The principal that `word` writes, in the one way it is written.
pub(crate) fn principal(word: &str) -> Option<Principal> {
    word.parse()
        .ok()
        .filter(|principal: &Principal| principal.to_string() == word)
}

/// Whose code ran, as a word: `branch:<name>`, `tag:<name>`, `pr`,
/// `pr:<number>` or `merged:<branch>`.
pub(crate) struct Ran<'code>(&'code Trigger);

impl<'code> Ran<'code> {
    /// That of `trigger` as one.
    pub(crate) const fn of(trigger: &'code Trigger) -> Self {
        Self(trigger)
    }
}

impl fmt::Display for Ran<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Trigger::Branch(name) => write!(f, "{BRANCH}:{}", Word::of(name)),
            Trigger::Tag(name) => write!(f, "{TAG}:{}", Word::of(name)),
            Trigger::PullRequest(None) => f.write_str(PULL_REQUEST),
            Trigger::PullRequest(Some(number)) => write!(f, "{PULL_REQUEST}:{number}"),
            Trigger::Merged(branch) => write!(f, "{MERGED}:{}", Word::of(branch)),
        }
    }
}

/// What `word` writes as [`Ran`] does.
pub(crate) fn ran(word: &str) -> Option<Trigger> {
    let Some((kind, of)) = word.split_once(':') else {
        return (word == PULL_REQUEST).then_some(Trigger::PullRequest(None));
    };
    match kind {
        BRANCH => name(of).map(Trigger::Branch),
        TAG => name(of).map(Trigger::Tag),
        PULL_REQUEST => number(of).map(|number| Trigger::PullRequest(Some(number))),
        MERGED => name(of).map(Trigger::Merged),
        _ => None,
    }
}
