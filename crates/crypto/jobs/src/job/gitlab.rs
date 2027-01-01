//! What GitLab CI says of a job:
//! <https://docs.gitlab.com/ci/secrets/id_token_authentication/>.

use serde::Deserialize;

use super::{Job, Protection, Repository, Trigger, Untold, number, pushed};
use crate::claims::told;

#[derive(Deserialize)]
struct Claims {
    /// In a merge request's pipeline the project it comes from, which need
    /// not be the one the job runs in.
    project_id: String,
    project_path: String,
    namespace_id: String,
    /// The project the job runs in, since GitLab 18.4.
    job_project_id: String,
    pipeline_source: String,
    ref_path: String,
    ref_protected: String,
    /// None where another project has the file.
    ci_config_ref_uri: Option<String>,
    environment: Option<String>,
    sha: String,
    pipeline_id: String,
    user_id: String,
}

/// The path of the file of `project` that `reference` names, such as
/// `gitlab.com/group/project//.gitlab-ci.yml@refs/heads/main`.
///
/// The file's name may hold `@refs/` too: what is cut off is the last, so
/// that no file passes for one of a shorter name.
fn file<'a>(reference: &'a str, project: &str) -> Option<&'a str> {
    let (of, rest) = reference.split_once("//")?;
    let _host = of.strip_suffix(project)?.strip_suffix('/')?;
    rest.rsplit_once("@refs/").map(|(path, _of)| path)
}

/// The job of a token with these claims.
///
/// One whose code comes from another project than it runs in is refused. So is
/// one started otherwise than by a push, by hand, by a schedule or by a merge
/// request: by a trigger's token or another pipeline. GitLab lets those alone
/// start or schedule the pipeline of a protected branch who may merge to it.
pub(super) fn job(claims: &[u8]) -> Result<Job, Untold> {
    let claims: Claims = told(claims).ok_or(Untold::Unclear)?;
    let trigger = match claims.pipeline_source.as_str() {
        "push" | "web" | "schedule" => pushed(&claims.ref_path),
        "merge_request_event" => Some(Trigger::PullRequest(None)),
        _ => return Err(Untold::Event),
    };
    let protection = match claims.ref_protected.as_str() {
        "true" => Some(Protection::Protected),
        "false" => Some(Protection::Open),
        _ => None,
    };
    let job = || {
        let workflow = file(claims.ci_config_ref_uri.as_deref()?, &claims.project_path)?;
        Some(Job {
            workflow: workflow.to_owned(),
            repository: Repository {
                id: number(&claims.project_id)
                    .filter(|_same| claims.job_project_id == claims.project_id)?,
                owner: number(&claims.namespace_id)?,
                name: claims.project_path,
            },
            trigger: trigger?,
            protection: protection?,
            run: number(&claims.pipeline_id)?,
            actor: number(&claims.user_id)?,
            commit: claims.sha,
            environment: claims.environment,
        })
    };
    job().ok_or(Untold::Unclear)
}
