//! A publisher as a page is told of it.

use serde::{Serialize, Serializer};

use super::{Grant, Publisher, Reach, Source, Who};
use crate::shape::{Code, Home};

#[derive(Serialize)]
struct Told<'of> {
    #[serde(flatten)]
    home: Home,
    /// The file that tells the jobs what to do, if it is of a service's.
    workflow: Option<&'of str>,
    may: May,
    /// Whose code its jobs run, unless it is that of any pull request, or a
    /// machine's own word.
    code: Option<Code<'of>>,
}

/// What the jobs may do with a version.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum May {
    Live,
    Candidate,
    Pull,
}

impl From<Reach> for May {
    fn from(reach: Reach) -> Self {
        match reach {
            Reach::Live => Self::Live,
            Reach::Candidates => Self::Candidate,
            Reach::PullRequests => Self::Pull,
        }
    }
}

impl<'of> From<&'of Source> for Code<'of> {
    fn from(source: &'of Source) -> Self {
        match source {
            Source::Branch(name) => Self::Branch(name),
            Source::Tags => Self::Tag(None),
            Source::Environment(name) => Self::Environment(name),
        }
    }
}

/// As an object of `service`, `issuer`, `repository`, `workflow`, `may`, which
/// is `live`, `candidate` or `pull`, and `code`, which has a `kind` and a
/// `name`. The number of the owner is not told. A machine with a key of its own
/// has the `service` `key`, its principal for the `issuer`, and neither
/// `repository`, `workflow` nor `code`.
impl Serialize for Publisher {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let told = match &self.0 {
            Who::Jobs(jobs) => Told {
                home: Home::new(&jobs.issuer, jobs.repository),
                workflow: Some(&jobs.workflow),
                may: jobs.grant.reach().into(),
                code: match &jobs.grant {
                    Grant::Live(source) | Grant::Candidates(source) => Some(source.into()),
                    Grant::PullRequests => None,
                },
            },
            Who::Machine(principal, reach) => Told {
                home: Home::machine(principal),
                workflow: None,
                may: (*reach).into(),
                code: None,
            },
        };
        told.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{Grant, Issuer, Publisher, Source};

    #[test]
    fn a_page_is_told_whose_jobs_may_do_what() {
        let told = |grant| {
            let publisher = Publisher::new(Issuer::github(), 7, 8, "deploy.yml".to_owned(), grant);
            serde_json::to_value(publisher.unwrap()).unwrap()
        };
        let expected = |may, code| {
            json!({
                "service": "github", "issuer": Issuer::github().url(), "repository": "7",
                "workflow": "deploy.yml", "may": may, "code": code,
            })
        };
        let main = Source::Branch("main".to_owned());
        assert_eq!(
            told(Grant::Live(main)),
            expected("live", json!({"kind": "branch", "name": "main"}))
        );
        assert_eq!(
            told(Grant::Candidates(Source::Tags)),
            expected("candidate", json!({"kind": "tag", "name": null}))
        );
        assert_eq!(
            told(Grant::Live(Source::Environment("shop".to_owned()))),
            expected("live", json!({"kind": "environment", "name": "shop"}))
        );
        assert_eq!(told(Grant::PullRequests), expected("pull", json!(null)));
    }

    #[test]
    fn a_page_is_told_which_machine_may_do_what() {
        for (reach, may) in [("live", "live"), ("candidate", "candidate"), ("pr", "pull")] {
            let publisher: Publisher = format!("key 2vxsx-fae {reach}").parse().unwrap();
            let expected = json!({
                "service": "key", "issuer": "2vxsx-fae", "repository": null, "workflow": null,
                "may": may, "code": null,
            });
            assert_eq!(serde_json::to_value(publisher).unwrap(), expected);
        }
    }
}
