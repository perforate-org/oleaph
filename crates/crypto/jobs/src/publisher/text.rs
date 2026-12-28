//! How a publisher reads as text, on one line:
//!
//! ```text
//! <service> <issuer> <repository> <owner> <workflow> <grant>
//! key <principal> pr|candidate|live
//! service = github | gitlab
//! grant   = pr | candidate <source> | live <source>
//! source  = branch:<name> | tags | environment:<name>
//! ```
//!
//! such as `github https://token.actions.githubusercontent.com 123 45
//! .github/workflows/deploy.yml live branch:main`. In the workflow's path and
//! the names a space, a control character and `%` are written as `%` and two
//! digits for each of their bytes, so that a word is a word.

use std::fmt;
use std::str::FromStr;

use super::{Grant, Jobs, Publisher, Reach, Source, Who};
use crate::word::{CANDIDATE, Issuing, KEY, LIVE, Word, issuer, name, principal};

const PULL_REQUESTS: &str = "pr";
const BRANCH: &str = "branch:";
const TAGS: &str = "tags";
const ENVIRONMENT: &str = "environment:";

/// The text is no publisher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a publisher is written `github|gitlab <issuer> <repository> <owner> <workflow> \
     pr|candidate|live [branch:<name>|tags|environment:<name>]` or `key <principal> \
     pr|candidate|live`"
)]
#[non_exhaustive]
pub struct BadPublisher;

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Branch(name) => write!(f, "{BRANCH}{}", Word::of(name)),
            Self::Tags => f.write_str(TAGS),
            Self::Environment(name) => write!(f, "{ENVIRONMENT}{}", Word::of(name)),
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

impl fmt::Display for Reach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PullRequests => PULL_REQUESTS,
            Self::Candidates => CANDIDATE,
            Self::Live => LIVE,
        })
    }
}

impl fmt::Display for Publisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Who::Jobs(jobs) => jobs.fmt(f),
            Who::Machine(principal, reach) => write!(f, "{KEY} {principal} {reach}"),
        }
    }
}

impl fmt::Display for Jobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {} {}",
            Issuing::of(&self.issuer),
            self.repository,
            self.owner,
            Word::of(&self.workflow),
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

fn reach(word: &str) -> Option<Reach> {
    match word {
        PULL_REQUESTS => Some(Reach::PullRequests),
        CANDIDATE => Some(Reach::Candidates),
        LIVE => Some(Reach::Live),
        _ => None,
    }
}

impl FromStr for Publisher {
    type Err = BadPublisher;

    fn from_str(text: &str) -> Result<Self, BadPublisher> {
        let words: Vec<&str> = text.split(' ').collect();
        if let [KEY, whose, may] = *words {
            let whose = principal(whose).ok_or(BadPublisher)?;
            return Ok(Self::machine(whose, reach(may).ok_or(BadPublisher)?));
        }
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
    use oleaph_crypto::Principal;
    use proptest::prelude::*;

    use super::*;
    use crate::{Issuer, Service};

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
        let expected = Publisher::new(
            Issuer::github(),
            123,
            45,
            ".github/workflows/put it.yml".to_owned(),
            Grant::Live(Source::Environment("100% real".to_owned())),
        );
        assert_eq!(publisher, expected.unwrap());
        assert_eq!(publisher.to_string(), text);
    }

    //= docs/apps.md#publish-from-a-machine-of-your-own
    //# The right is `pr`, `candidate` or `live`, as for a job but with no
    //# source
    #[test]
    fn a_machine_is_a_line() {
        let anonymous = Principal::from_bytes(&[4]).unwrap();
        for (text, reach) in [
            ("key 2vxsx-fae pr", Reach::PullRequests),
            ("key 2vxsx-fae candidate", Reach::Candidates),
            ("key 2vxsx-fae live", Reach::Live),
        ] {
            let publisher = Publisher::machine(anonymous, reach);
            assert_eq!(publisher.to_string(), text);
            assert_eq!(text.parse(), Ok(publisher));
        }
        for bad in [
            "key 2vxsx-fae",
            "key 2vxsx-fae all",
            "key 2vxsx-fae live branch:main",
            "key 2VXSX-FAE live",
            "key 2vxsx-fab live",
            "2vxsx-fae live",
        ] {
            assert_eq!(bad.parse::<Publisher>(), Err(BadPublisher), "{bad}");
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
