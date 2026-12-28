//! How a publisher reads as text, on one line:
//!
//! ```text
//! <service> <issuer> <repository> <owner> <workflow> <grant>
//! service = github | gitlab
//! grant   = pr | candidate <source> | live <source>
//! source  = branch:<name> | tags | environment:<name>
//! ```
//!
//! such as `github https://token.actions.githubusercontent.com 123 45
//! .github/workflows/deploy.yml live branch:main`. In the workflow's path and
//! the names a space, a control character and `%` are written as `%` and two
//! digits for each of their bytes, so that a word is a word.

use std::fmt::{self, Write as _};
use std::str::FromStr;

use super::{Grant, Publisher, Right, Source};
use crate::{Issuer, Service};

const GITHUB: &str = "github";
const GITLAB: &str = "gitlab";
const PULL_REQUESTS: &str = "pr";
const CANDIDATE: &str = "candidate";
const LIVE: &str = "live";
const BRANCH: &str = "branch:";
const TAGS: &str = "tags";
const ENVIRONMENT: &str = "environment:";

/// The text is no publisher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a publisher is written `github|gitlab <issuer> <repository> <owner> <workflow> \
     pr|candidate|live [branch:<name>|tags|environment:<name>]`"
)]
#[non_exhaustive]
pub struct BadPublisher;

/// What the number of a pull request comes after.
const PULL_REQUEST: &str = "pr-";
const CLOSING: &str = "close-";

/// The text is no right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a right is written `live|candidate|pr-<number>|close-<number>`")]
#[non_exhaustive]
pub struct BadRight;

/// `live`, `candidate`, `pr-12` or `close-12`.
impl fmt::Display for Right {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PullRequest(number) => write!(f, "{PULL_REQUEST}{number}"),
            Self::Closing(number) => write!(f, "{CLOSING}{number}"),
            Self::Candidate => f.write_str(CANDIDATE),
            Self::Live => f.write_str(LIVE),
        }
    }
}

impl FromStr for Right {
    type Err = BadRight;

    fn from_str(text: &str) -> Result<Self, BadRight> {
        let of = |prefix| text.strip_prefix(prefix)?.parse().ok();
        let right = match text {
            CANDIDATE => Self::Candidate,
            LIVE => Self::Live,
            _ => {
                let closing = || of(CLOSING).map(Self::Closing);
                let numbered = of(PULL_REQUEST).map(Self::PullRequest).or_else(closing);
                numbered.ok_or(BadRight)?
            }
        };
        // Each is written in one way: no `pr-+12`.
        if right.to_string() == text {
            Ok(right)
        } else {
            Err(BadRight)
        }
    }
}

/// A name as a word.
struct Word<'name>(&'name str);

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
fn name(word: &str) -> Option<String> {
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

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Branch(name) => write!(f, "{BRANCH}{}", Word(name)),
            Self::Tags => f.write_str(TAGS),
            Self::Environment(name) => write!(f, "{ENVIRONMENT}{}", Word(name)),
        }
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PullRequests => f.write_str(PULL_REQUESTS),
            Self::Candidates(source) => write!(f, "{CANDIDATE} {source}"),
            Self::Live(source) => write!(f, "{LIVE} {source}"),
        }
    }
}

impl fmt::Display for Publisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let service = match self.issuer.service() {
            Service::GitHub => GITHUB,
            Service::GitLab => GITLAB,
        };
        write!(
            f,
            "{service} {} {} {} {} {}",
            self.issuer.url(),
            self.repository,
            self.owner,
            Word(&self.workflow),
            self.grant
        )
    }
}

fn source(word: &str) -> Option<Source> {
    if word == TAGS {
        return Some(Source::Tags);
    }
    if let Some(branch) = word.strip_prefix(BRANCH) {
        return name(branch).map(Source::Branch);
    }
    name(word.strip_prefix(ENVIRONMENT)?).map(Source::Environment)
}

fn grant(words: &[&str]) -> Option<Grant> {
    match *words {
        [PULL_REQUESTS] => Some(Grant::PullRequests),
        [CANDIDATE, code] => source(code).map(Grant::Candidates),
        [LIVE, code] => source(code).map(Grant::Live),
        _ => None,
    }
}

fn issuer(service: &str, url: &str) -> Option<Issuer> {
    let service = match service {
        GITHUB => Service::GitHub,
        GITLAB => Service::GitLab,
        _ => return None,
    };
    Issuer::new(url, service).ok()
}

impl FromStr for Publisher {
    type Err = BadPublisher;

    fn from_str(text: &str) -> Result<Self, BadPublisher> {
        let words: Vec<&str> = text.split(' ').collect();
        let [service, url, repository, owner, workflow, ref rights @ ..] = *words else {
            return Err(BadPublisher);
        };
        Self::new(
            issuer(service, url).ok_or(BadPublisher)?,
            crate::job::number(repository).ok_or(BadPublisher)?,
            crate::job::number(owner).ok_or(BadPublisher)?,
            name(workflow).ok_or(BadPublisher)?,
            grant(rights).ok_or(BadPublisher)?,
        )
        .map_err(|_incomplete| BadPublisher)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn sources() -> impl Strategy<Value = Source> {
        prop_oneof![
            "\\PC{1,8}|[ %\n\u{3000}]{1,3}".prop_map(Source::Branch),
            Just(Source::Tags),
            ".{1,8}".prop_map(Source::Environment),
        ]
    }

    fn publishers() -> impl Strategy<Value = Publisher> {
        let issuers = prop_oneof![
            Just(Issuer::github()),
            Just(Issuer::new("https://git.example.com:8443/ci", Service::GitLab).unwrap()),
        ];
        let grants = prop_oneof![
            Just(Grant::PullRequests),
            sources().prop_map(Grant::Candidates),
            sources().prop_map(Grant::Live),
        ];
        (issuers, any::<(u64, u64)>(), ".{1,12}", grants).prop_map(
            |(issuer, (repository, owner), workflow, grant)| {
                Publisher::new(issuer, repository, owner, workflow, grant).unwrap()
            },
        )
    }

    proptest! {
        #[test]
        fn a_publisher_reads_as_it_is_written(publisher in publishers()) {
            let text = publisher.to_string();
            prop_assert_eq!(text.split_whitespace().collect::<Vec<_>>().join(" "), &*text);
            prop_assert_eq!(text.parse(), Ok(publisher));
        }

        #[test]
        fn what_reads_is_written_so(text in "(github|gitlab) https://a\\.b 0?[0-9] [0-9] [a%2-5]{1,4} (pr|live tags|live branch:[a%2-5]{1,4})") {
            if let Ok(publisher) = text.parse::<Publisher>() {
                prop_assert_eq!(publisher.to_string(), text);
            }
        }
    }

    #[test]
    fn a_publisher_is_a_line() {
        let text = "github https://token.actions.githubusercontent.com 123 45 \
                    .github/workflows/put%20it.yml live environment:100%25%20real";
        let publisher: Publisher = text.parse().unwrap();
        assert_eq!(publisher.workflow, ".github/workflows/put it.yml");
        assert_eq!(
            publisher.grant,
            Grant::Live(Source::Environment("100% real".to_owned()))
        );
        assert_eq!(publisher.to_string(), text);
    }

    #[test]
    fn a_right_reads_as_it_is_written() {
        for (right, text) in [
            (Right::Live, "live"),
            (Right::Candidate, "candidate"),
            (Right::PullRequest(12), "pr-12"),
            (Right::Closing(0), "close-0"),
        ] {
            assert_eq!(right.to_string(), text);
            assert_eq!(text.parse(), Ok(right));
        }
        for bad in ["", "pr", "pr-", "pr-+1", "pr-01", "close-x", "Live"] {
            assert_eq!(bad.parse::<Right>(), Err(BadRight), "{bad}");
        }
    }

    #[test]
    fn what_is_no_publisher_does_not_read() {
        let good = "gitlab https://gitlab.com 20 72 .gitlab-ci.yml candidate branch:main";
        assert!(good.parse::<Publisher>().is_ok());
        for (from, to) in [
            ("gitlab ", "forge "),
            ("https", "http"),
            (" 20", " 020"),
            (" 72", ""),
            (" .gitlab", "  .gitlab"),
            (".gitlab-ci.yml", "%2Egitlab-ci.yml"),
            (".gitlab-ci.yml", "a%2"),
            (".gitlab-ci.yml", "a%FF"),
            ("candidate", "pr"),
            ("candidate", "all"),
            ("branch:main", "branch:"),
            ("branch:main", "main"),
            ("branch:main", ""),
            ("branch:main", "branch:main tags"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_eq!(bad.parse::<Publisher>(), Err(BadPublisher), "{bad}");
        }
    }
}
