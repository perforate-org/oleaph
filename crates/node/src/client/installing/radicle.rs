//! What a Radicle node's CI broker tells of, built and put in place.
//!
//! The broker (`radicle-ci-broker`) runs a program for each change, an
//! adapter: it writes one line of JSON to it that says what changed, and reads
//! two from it, once the build started and once it is over. `oleaph radicle`
//! is one that has another do the build, such as `radicle-ci-ambient`, which
//! does it in a virtual machine. So the code that is built never sees the key
//! that the result is put in place with.
//!
//! The broker tells of every push that the node hears of, of anybody and to
//! any branch. Which commit a branch of the repository is at is for its
//! delegates to say: the node works that out, and keeps it in its storage.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use oleaph_jobs::{Right, Trigger};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::Command;

use super::checkout::{Untraced, git};
use crate::NodeError;
use crate::args::project::keyed::Checkout;
use crate::args::project::radicle::Radicle;

/// Nothing was put in place of what a broker told.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfollowed {
    /// The broker wrote something else than this reads.
    #[error("not what a CI broker tells: {0}")]
    Untold(#[source] serde_json::Error),
    /// The program that builds could not be run.
    #[error("{0} does not run: {1}")]
    Unrun(PathBuf, #[source] io::Error),
    /// It ended without a word on how the build went.
    #[error("{0} did not say how the build went")]
    Unfinished(PathBuf),
    /// The node's repositories are nowhere to be found.
    #[error("where does the Radicle node keep its repositories? Name it with --storage")]
    Unstored,
}

/// What a broker tells: what this needs of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Told {
    repository: Repository,
    /// The branch or tag of a push, and its new commits, the newest first: an
    /// adapter builds that one.
    branch: Option<String>,
    #[serde(default)]
    commits: Vec<String>,
    patch: Option<Patch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Repository {
    id: String,
    default_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Patch {
    id: String,
    commits: Vec<String>,
}

/// What the program that builds says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "response", rename_all = "lowercase")]
enum Said {
    /// It has begun.
    Triggered,
    /// It is over.
    Finished { result: Outcome },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Success,
    #[serde(other)]
    Failure,
}

/// What the broker reads when a build went well but its result was not put in
/// place.
const FAILED: &str = r#"{"response":"finished","result":"failure"}"#;

/// Names the folder that an adapter is to build instead of the commit that it
/// is told of, as `rad-ci` has it do with what is not committed yet.
const UNCOMMITTED: &str = "RADICLE_CI_ADAPTER_SOURCE_DIR";

/// How many digits of a patch's id make the number of its pull request: as
/// many as every reader of JSON takes for a number.
const DIGITS: usize = 13;

/// The code that is to be put in place.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    repository: String,
    code: Trigger,
    commit: String,
    right: Right,
}

impl Checkout for Change {
    type Error = Untraced;

    fn repository(&self) -> Result<String, Untraced> {
        Ok(self.repository.clone())
    }

    fn code(&self) -> Result<Trigger, Untraced> {
        Ok(self.code.clone())
    }

    fn commit(&self) -> Result<String, Untraced> {
        Ok(self.commit.clone())
    }
}

impl Told {
    /// What of it is to be put in place as `radicle` says, if any is.
    fn change(self, radicle: &Radicle) -> Option<Change> {
        let Repository {
            id: repository,
            default_branch,
        } = self.repository;
        let (code, commits, right) = if let Some(Patch { id, commits }) = self.patch {
            let number = u64::from_str_radix(id.get(..DIGITS)?, 16).ok()?;
            let right = Right::PullRequest(number);
            (Trigger::PullRequest(Some(number)), commits, right)
        } else {
            let (branch, right) = radicle.merged(&default_branch);
            let pushed = self.branch.filter(|pushed| pushed == branch)?;
            (Trigger::Branch(pushed), self.commits, right)
        };
        Some(Change {
            repository,
            code,
            commit: commits.into_iter().next()?,
            right,
        })
    }
}

impl Change {
    /// Whether it still is what its name says in the node's `storage`: a patch
    /// is whatever its author says, but a branch is at the commit that the
    /// delegates agree on, and not where anybody else pushed one of its name.
    fn holds(&self, storage: &Path) -> bool {
        let Trigger::Branch(branch) = &self.code else {
            return true;
        };
        let name = self.repository.trim_start_matches("rad:");
        let dir = format!("--git-dir={}", storage.join(name).display());
        let branch = format!("refs/heads/{branch}");
        let at = git(&[&dir, "rev-parse", "--verify", "--quiet", &branch]);
        at.as_ref() == Some(&self.commit)
    }
}

/// Where the Radicle node of this machine keeps its repositories, as `env`
/// says.
fn stored(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let own = env("RAD_HOME").map(PathBuf::from);
    let home = own.or_else(|| Some(PathBuf::from(env("HOME")?).join(".radicle")));
    home.map(|home| home.join("storage"))
}

/// Has the program that `radicle` names build what the broker tells of on the
/// standard input, puts what it leaves in place, and answers the broker on the
/// standard output.
///
/// # Errors
///
/// When the broker or the program say something else than these do, and those
/// of [`deploy`](super::deploy).
pub async fn follow(radicle: &Radicle) -> Result<(), NodeError> {
    let mut line = String::new();
    let _length = BufReader::new(tokio::io::stdin())
        .read_line(&mut line)
        .await?;
    let told: Told = serde_json::from_str(&line).map_err(Unfollowed::Untold)?;
    let committed = std::env::var_os(UNCOMMITTED).is_none();
    let change = committed.then(|| told.change(radicle)).flatten();
    let Some(built) = build(radicle, &line).await? else {
        return Ok(());
    };
    let placed = match change {
        Some(change) => place(radicle, &change).await,
        None => Ok(None),
    };
    let answer = if placed.is_ok() { &built } else { FAILED };
    say(answer).await?;
    if let Some(said) = placed? {
        // The broker keeps this in its log.
        let mut log = tokio::io::stderr();
        log.write_all(format!("{said}\n").as_bytes()).await?;
    }
    Ok(())
}

/// Tells the broker `line`.
async fn say(line: &str) -> io::Result<()> {
    let mut broker = tokio::io::stdout();
    broker.write_all(format!("{line}\n").as_bytes()).await?;
    broker.flush().await
}

/// Runs the program that builds what `line` tells of, and passes on what it
/// says, but for the word that all went well: this is that word, if so.
async fn build(radicle: &Radicle, line: &str) -> Result<Option<String>, NodeError> {
    let [program, args @ ..] = radicle.builder() else {
        return Ok(None);
    };
    let unrun = |error| Unfollowed::Unrun(program.into(), error);
    let mut builder = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(unrun)?;
    if let Some(mut told) = builder.stdin.take() {
        told.write_all(line.as_bytes()).await.map_err(unrun)?;
    }
    let mut over = None;
    if let Some(says) = builder.stdout.take() {
        let mut lines = BufReader::new(says).lines();
        while let Some(said) = lines.next_line().await? {
            match serde_json::from_str(&said).map_err(Unfollowed::Untold)? {
                Said::Triggered => say(&said).await?,
                Said::Finished { result } => over = Some((result, said)),
            }
        }
    }
    let ended = builder.wait().await?;
    match over {
        Some((Outcome::Success, said)) if ended.success() => Ok(Some(said)),
        Some((Outcome::Failure, said)) => {
            say(&said).await?;
            Ok(None)
        }
        Some((Outcome::Success, _)) | None => Err(Unfollowed::Unfinished(program.into()).into()),
    }
}

/// Puts what was built of `change` in place, and says what that did, unless
/// the change does not hold any more.
async fn place(radicle: &Radicle, change: &Change) -> Result<Option<String>, NodeError> {
    let own = || stored(|name| std::env::var(name).ok());
    let storage = radicle.storage().map(Path::to_owned).or_else(own);
    if !change.holds(&storage.ok_or(Unfollowed::Unstored)?) {
        let (Change { code, commit, .. }, id) = (change, &change.repository);
        return Ok(Some(format!(
            "not deployed: {commit} is not where {id} is at, as its delegates say ({code:?})"
        )));
    }
    let (settings, deploying) = radicle.deploying(change.right);
    let deployment = deploying.settle(settings)?;
    super::put(&deployment, change).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUSH: &str = r#"{"request":"trigger","version":1,"event_type":"push","repository":{
        "id":"rad:z1","name":"shop","description":"","private":false,"default_branch":"main",
        "delegates":[]},"pusher":{"id":"did:key:z6","alias":null},"before":"0a","after":"0a",
        "branch":"main","commits":["0a"]}"#;

    /// What a line of options makes of what the broker tells in `told`.
    fn change(options: &str, told: &str) -> Option<Change> {
        let line = format!("radicle shop --key ci --settings s.toml {options}-- build");
        let line = line.split(' ').map(str::to_owned);
        let Ok(crate::args::Invocation::Radicle(radicle)) = crate::args::parse(line) else {
            panic!("parses: {options}");
        };
        let told: Told = serde_json::from_str(told).unwrap();
        told.change(&radicle)
    }

    #[test]
    fn a_push_to_the_branch_is_what_goes_live() {
        let live = change("", PUSH).unwrap();
        assert_eq!(live.right, Right::Live);
        assert_eq!(live.repository(), Ok("rad:z1".to_owned()));
        assert_eq!(live.code(), Ok(Trigger::Branch("main".to_owned())));
        assert_eq!(live.commit(), Ok("0a".to_owned()));
        assert_eq!(change("--preview ", PUSH).unwrap().right, Right::Candidate);
        assert_eq!(change("--branch stable ", PUSH), None);
        let other = PUSH.replace(r#""branch":"main""#, r#""branch":"stable""#);
        assert_eq!(change("", &other), None);
        assert!(change("--branch stable ", &other).is_some());
        let newest = PUSH.replace(r#"["0a"]"#, r#"["0c","0a"]"#);
        assert_eq!(change("", &newest).unwrap().commit(), Ok("0c".to_owned()));
        assert_eq!(change("", &PUSH.replace(r#"["0a"]"#, "[]")), None);
    }

    //= docs/apps.md#publish-from-radicle
    //# with a number that the first 13 digits of its id make
    #[test]
    fn a_patch_has_a_number_of_its_own() {
        let patch = |id: &str| {
            format!(
                r#"{{"request":"trigger","version":1,"event_type":"patch","repository":{{
                "id":"rad:z1","default_branch":"main"}},"action":"Created","patch":{{
                "id":"{id}","before":"0a","after":"0b","commits":["0b"]}}}}"#
            )
        };
        let shown = change("", &patch("fffffffffffff0a0b0c0d0e0f0a0b0c0d0e0f0a0")).unwrap();
        let most = (1 << 52) - 1;
        assert_eq!(shown.right, Right::PullRequest(most));
        assert_eq!(shown.code(), Ok(Trigger::PullRequest(Some(most))));
        assert_eq!(shown.commit(), Ok("0b".to_owned()));
        assert!(shown.holds(Path::new("nowhere")), "its author's word");
        for bad in ["", "ffff", "xfffffffffffffffffffffffffffffffffffffff"] {
            assert_eq!(change("", &patch(bad)), None, "{bad}");
        }
    }

    #[test]
    fn a_node_keeps_its_repositories_at_home() {
        let env = |own: Option<&'static str>| {
            move |name: &str| match name {
                "RAD_HOME" => own.map(str::to_owned),
                "HOME" => Some("/home/me".to_owned()),
                _ => None,
            }
        };
        let own = stored(env(Some("/rad")));
        assert_eq!(own, Some(PathBuf::from("/rad/storage")));
        let usual = stored(env(None));
        assert_eq!(usual, Some(PathBuf::from("/home/me/.radicle/storage")));
        assert_eq!(stored(|_| None), None);
    }
}
