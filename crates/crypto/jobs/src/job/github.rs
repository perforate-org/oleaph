//! What GitHub Actions says of a job:
//! <https://docs.github.com/en/actions/reference/security/oidc>.

use serde::Deserialize;

use super::{Job, Protection, Repository, Trigger, Untold, number, pushed};
use crate::claims::told;

#[derive(Deserialize)]
struct Claims {
    repository: String,
    repository_id: String,
    repository_owner_id: String,
    event_name: String,
    #[serde(rename = "ref")]
    reference: String,
    workflow_ref: String,
    environment: Option<String>,
    sha: String,
    run_id: String,
    actor_id: String,
}

/// The pull request that `reference` is of: its merge while it is open, or
/// closed without one, and otherwise the branch it was merged into.
fn pull_request(reference: &str) -> Option<Trigger> {
    if let Some(pull) = reference.strip_prefix("refs/pull/") {
        let number = pull.strip_suffix("/merge").and_then(number)?;
        return Some(Trigger::PullRequest(Some(number)));
    }
    match pushed(reference)? {
        Trigger::Branch(branch) => Some(Trigger::Merged(branch)),
        Trigger::Tag(_) | Trigger::PullRequest(_) | Trigger::Merged(_) => None,
    }
}

/// The job of a token with these claims.
///
/// `pull_request_target`, `issue_comment` and `workflow_run` start a job on
/// the default branch that others had a hand in, and the token does not say
/// so but by the event's name: they are refused, as is every event not known.
/// A `schedule` runs the default branch as it stands, by the file that lies
/// there: nobody has a hand in that who may not push to it.
pub(super) fn job(claims: &[u8]) -> Result<Job, Untold> {
    let claims: Claims = told(claims).ok_or(Untold::Unclear)?;
    let trigger = match claims.event_name.as_str() {
        "push" | "workflow_dispatch" | "release" | "schedule" => pushed(&claims.reference),
        "pull_request" => pull_request(&claims.reference),
        _ => return Err(Untold::Event),
    };
    // `owner/name/.github/workflows/file.yml@refs/heads/main`.
    let workflow = claims
        .workflow_ref
        .strip_prefix(&claims.repository)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix(&claims.reference))
        .and_then(|rest| rest.strip_suffix('@'));
    let job = || {
        Some(Job {
            repository: Repository {
                id: number(&claims.repository_id)?,
                owner: number(&claims.repository_owner_id)?,
                name: claims.repository.clone(),
            },
            workflow: workflow?.to_owned(),
            trigger: trigger?,
            protection: Protection::Unstated,
            run: number(&claims.run_id)?,
            actor: number(&claims.actor_id)?,
            commit: claims.sha,
            environment: claims.environment,
        })
    };
    job().ok_or(Untold::Unclear)
}
