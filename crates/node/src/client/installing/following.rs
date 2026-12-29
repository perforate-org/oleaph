//! What a branch of a git repository holds, built and put in place each time
//! it is at another commit.
//!
//! This asks the repository's server at intervals, so it goes with any that
//! speaks git, and what it missed while it was away it finds when it is back.
//! What a server tells by itself (a webhook) may get lost: Twigpine's nodes
//! drop those that they have no room for.
//!
//! The build runs code of others in a folder that has nothing of git's: what
//! git goes by (its configuration, its hooks) lies beside it, where the build
//! need not get to.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use oleaph_jobs::{Right, Trigger};
use tokio::process::Command;
use tokio::time::{Instant, MissedTickBehavior};

use super::checkout::{Untraced, bare};
use super::{SETTINGS, put};
use crate::NodeError;
use crate::args::keeping::Pace;
use crate::args::project::following::Following;
use crate::args::project::keyed::Checkout;

/// What a branch holds was not put in place.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Astray {
    /// Git did not do as asked.
    #[error("git {0}: {1}")]
    Git(String, String),
    /// Git did not end.
    #[error("git {0} took too long")]
    Slow(String),
    /// The repository has no such branch.
    #[error("the repository has no branch {0}")]
    Branchless(String),
    /// It has no commit, or none that it calls its main branch.
    #[error("which branch is the repository's main one? Name it with --branch")]
    Headless,
    /// None of those who may has signed the commit.
    #[error("{commit} is not signed by one of {}: {why}", .signers.display())]
    Unsigned {
        /// The commit.
        commit: String,
        /// The file that lists who may.
        signers: PathBuf,
        /// What git says of it.
        why: String,
    },
    /// The branch went back, or somewhere else.
    #[error("{0} does not come after {1}, which was put in place last")]
    Backwards(String, String),
    /// The program that builds could not be run.
    #[error("{0} does not run: {1}")]
    Unrun(PathBuf, #[source] io::Error),
    /// The build failed.
    #[error("{0} failed: {1}")]
    Failed(PathBuf, std::process::ExitStatus),
}

/// How long git may take for one thing: ten minutes.
const PATIENCE: Duration = Duration::from_secs(600);

/// The longest that a commit is let be that could not be put in place: an
/// hour.
const LONGEST: Duration = Duration::from_secs(3_600);

/// The ref that keeps the commit that was fetched last.
const FETCHED: &str = "refs/oleaph/fetched";

/// The ref that keeps the commit that was put in place last.
const PLACED: &str = "refs/oleaph/placed";

/// Why a commit is not signed by anybody, of which git says nothing.
const NO_SIGNATURE: &str = "it has no signature";

/// Where a branch is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tip {
    branch: String,
    commit: String,
}

/// The commit of a branch of a repository.
#[derive(Debug)]
struct Fetched {
    repository: String,
    tip: Tip,
}

impl Checkout for Fetched {
    type Error = Untraced;

    fn repository(&self) -> Result<String, Untraced> {
        Ok(self.repository.clone())
    }

    fn code(&self) -> Result<Trigger, Untraced> {
        Ok(Trigger::Branch(self.tip.branch.clone()))
    }

    fn commit(&self) -> Result<String, Untraced> {
        Ok(self.tip.commit.clone())
    }
}

/// A commit that could not be put in place, which is tried again at longer
/// and longer intervals: the reason may lie elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stuck {
    commit: String,
    wait: Duration,
    until: Instant,
}

impl Stuck {
    /// `commit` could not be put in place at `now`, where rounds start `pace`
    /// after each other and `before` is what could not be the last time.
    fn at(now: Instant, commit: String, pace: Duration, before: Option<Self>) -> Self {
        let again = before.filter(|before| before.commit == commit);
        let wait = again.map_or(pace, |last| last.wait.saturating_mul(2));
        let wait = wait.min(LONGEST.max(pace));
        Self {
            commit,
            wait,
            until: now.checked_add(wait).unwrap_or(now),
        }
    }

    /// Whether `tip` is to be let be at `now`.
    fn holds(&self, tip: &Tip, now: Instant) -> bool {
        self.commit == tip.commit && now < self.until
    }
}

/// What a machine has of the repository that it follows.
#[derive(Debug)]
struct Copy<'a> {
    following: &'a Following,
    /// What git keeps.
    git: PathBuf,
    /// The files of the commit that is built.
    tree: PathBuf,
}

/// Puts what the branch that `following` names holds in place, once or each
/// time it is at another commit.
///
/// The standard output says what was put in place. What fails is said on the
/// standard error and tried again, unless this is done only once.
///
/// # Errors
///
/// When the folder cannot be written. If it is done once, also when the
/// repository does not answer, the commit is not to be put in place, or its
/// build fails, and those of [`deploy`](super::deploy).
pub async fn follow(following: &Following) -> Result<(), NodeError> {
    let copy = Copy::open(following).await?;
    let pace = match following.pace() {
        Pace::Once => {
            if let Some(tip) = copy.news().await? {
                say(&copy.place(tip).await?)?;
            }
            return Ok(());
        }
        Pace::Every(pace) => pace,
    };
    let mut rounds = tokio::time::interval(pace);
    rounds.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut stuck: Option<Stuck> = None;
    loop {
        let now = rounds.tick().await;
        let tip = match copy.news().await {
            Ok(Some(tip)) => tip,
            Ok(None) => continue,
            Err(error) => {
                complain(&error)?;
                continue;
            }
        };
        if stuck.as_ref().is_some_and(|stuck| stuck.holds(&tip, now)) {
            continue;
        }
        let commit = tip.commit.clone();
        stuck = match copy.place(tip).await {
            Ok(said) => {
                say(&said)?;
                None
            }
            Err(error) => {
                complain(&error)?;
                Some(Stuck::at(Instant::now(), commit, pace, stuck))
            }
        };
    }
}

/// Tells whoever runs this what was put in place.
fn say(said: &str) -> io::Result<()> {
    use io::Write as _;
    writeln!(io::stdout(), "{said}")
}

/// Tells them what was not.
fn complain(error: &NodeError) -> io::Result<()> {
    use io::Write as _;
    writeln!(io::stderr(), "oleaph: {error}")
}

/// Where the branch is that `told` lists, as `git ls-remote --symref` does:
/// `branch`, or else the one that `HEAD` is.
fn listed(told: &str, branch: Option<&str>) -> Option<Tip> {
    let lines = || told.lines().filter_map(|line| line.split_once('\t'));
    let main =
        || lines().find_map(|(at, name)| at.strip_prefix("ref: ").filter(|_| name == "HEAD"));
    let (branch, name) = match branch {
        Some(branch) => (branch, format!("refs/heads/{branch}")),
        None => (main()?.strip_prefix("refs/heads/")?, "HEAD".to_owned()),
    };
    let mut commits = lines().filter(|(at, _)| !at.starts_with("ref: "));
    let (commit, _) = commits.find(|(_, listed)| *listed == name)?;
    Some(Tip {
        branch: branch.to_owned(),
        commit: commit.to_owned(),
    })
}

impl<'a> Copy<'a> {
    /// The one in the folder that `following` names, which it makes.
    async fn open(following: &'a Following) -> Result<Self, NodeError> {
        let folder = std::path::absolute(following.folder())?;
        let copy = Self {
            following,
            git: folder.join("git"),
            tree: folder.join("tree"),
        };
        std::fs::create_dir_all(&copy.git)?;
        let _made = copy.git(&["init", "--quiet"]).await?;
        Ok(copy)
    }

    /// What git says to `args`.
    async fn git(&self, args: &[&str]) -> Result<String, Astray> {
        let what = || (*args.first().unwrap_or(&"")).to_owned();
        let mut git = Command::new("git");
        let git = git.arg("--git-dir").arg(&self.git);
        let git = git.arg("--work-tree").arg(&self.tree).args(args);
        // Nobody is there to type a password.
        let git = git.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
        let told = tokio::time::timeout(PATIENCE, git.kill_on_drop(true).output()).await;
        let told = told.map_err(|_late| Astray::Slow(what()))?;
        let told = told.map_err(|error| Astray::Unrun("git".into(), error))?;
        if told.status.success() {
            return Ok(String::from_utf8_lossy(&told.stdout).trim().to_owned());
        }
        let url = self.following.repository();
        let why = String::from_utf8_lossy(&told.stderr);
        let why = why.trim().replace(url, &bare(url));
        Err(Astray::Git(what(), why))
    }

    /// The commit that was put in place last.
    async fn placed(&self) -> Option<String> {
        let placed = ["rev-parse", "--verify", "--quiet", PLACED];
        self.git(&placed).await.ok()
    }

    /// Where the branch is, unless that was put in place last.
    async fn news(&self) -> Result<Option<Tip>, NodeError> {
        let branch = self.following.branch();
        let name = branch.map_or_else(|| "HEAD".to_owned(), |name| format!("refs/heads/{name}"));
        let url = self.following.repository();
        let asks = ["ls-remote", "--symref", "--", url, &name];
        let told = self.git(&asks).await?;
        let tip = listed(&told, branch).ok_or_else(|| {
            let branch = branch.map(str::to_owned);
            branch.map_or(Astray::Headless, Astray::Branchless)
        })?;
        let placed = self.placed().await;
        Ok((placed.as_ref() != Some(&tip.commit)).then_some(tip))
    }

    /// Fetches the branch that `tip` names, builds what it holds by now, puts
    /// that in place, and says what that did.
    async fn place(&self, tip: Tip) -> Result<String, NodeError> {
        let url = self.following.repository();
        let whole = format!("+refs/heads/{}:{FETCHED}", tip.branch);
        let _said = self
            .git(&["fetch", "--quiet", "--no-tags", "--", url, &whole])
            .await?;
        let commit = self.git(&["rev-parse", "--verify", FETCHED]).await?;
        if let Some(signers) = self.following.signers() {
            self.vouched(&commit, signers).await?;
        }
        self.spread(&commit).await?;
        self.build().await?;

        let own = self.tree.join(SETTINGS);
        let settings = self.following.settings().unwrap_or(&own);
        let (deploying, right) = self.following.deploying();
        let deployment = deploying.settle(settings)?.within(&self.tree);
        let fetched = Fetched {
            repository: bare(url),
            tip: Tip {
                branch: tip.branch,
                commit,
            },
        };
        let said = put(&deployment, &fetched).await?;
        let Tip { branch, commit: at } = &fetched.tip;
        let _kept = self.git(&["update-ref", PLACED, at]).await?;
        let tried = if right == Right::Candidate {
            "try "
        } else {
            ""
        };
        Ok(format!("{tried}{branch} at {at}\n{said}"))
    }

    /// Whether one of those whom `signers` lists signed `commit`, and it comes
    /// after the one that was put in place last: a server could tell of an
    /// older one, which has a signature too.
    async fn vouched(&self, commit: &str, signers: &Path) -> Result<(), Astray> {
        let listed = format!("gpg.ssh.allowedSignersFile={}", signers.display());
        // Only the file says who may, and no keys that the machine has.
        let others = ["gpg", "gpg.openpgp", "gpg.x509"].map(|kind| format!("{kind}.program=false"));
        let mut args = vec!["-c", &listed, "-c", "gpg.ssh.program=ssh-keygen"];
        args.extend(others.iter().flat_map(|other| ["-c", other]));
        args.extend(["verify-commit", commit]);
        if let Err(error) = self.git(&args).await {
            let Astray::Git(_, why) = error else {
                return Err(error);
            };
            return Err(Astray::Unsigned {
                commit: commit.to_owned(),
                signers: signers.to_owned(),
                why: if why.is_empty() {
                    NO_SIGNATURE.to_owned()
                } else {
                    why
                },
            });
        }
        let Some(placed) = self.placed().await else {
            return Ok(());
        };
        let after = ["merge-base", "--is-ancestor", &placed, commit];
        let after = self.git(&after).await;
        let back = |_error| Astray::Backwards(commit.to_owned(), placed.clone());
        after.map(drop).map_err(back)
    }

    /// Lays the files of `commit` out where nothing is left of others.
    async fn spread(&self, commit: &str) -> Result<(), NodeError> {
        match std::fs::remove_dir_all(&self.tree) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            Ok(()) | Err(_) => std::fs::create_dir_all(&self.tree)?,
        }
        let lays = ["checkout", "--quiet", "--force", "--detach", commit];
        Ok(self.git(&lays).await.map(drop)?)
    }

    /// Has the program that the command line names build them.
    async fn build(&self) -> Result<(), Astray> {
        let [program, args @ ..] = self.following.builder() else {
            return Ok(());
        };
        let unrun = |error| Astray::Unrun(program.into(), error);
        let mut builder = Command::new(program);
        let builder = builder.args(args).current_dir(&self.tree);
        let builder = builder.stdin(Stdio::null()).kill_on_drop(true);
        let ended = builder.status().await.map_err(unrun)?;
        if ended.success() {
            Ok(())
        } else {
            Err(Astray::Failed(program.into(), ended))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip(branch: &str, commit: &str) -> Tip {
        Tip {
            branch: branch.to_owned(),
            commit: commit.to_owned(),
        }
    }

    #[test]
    fn a_server_lists_where_its_branches_are() {
        let head = "ref: refs/heads/trunk\tHEAD\n0a\tHEAD";
        assert_eq!(listed(head, None), Some(tip("trunk", "0a")));
        let main = "0b\trefs/heads/main";
        assert_eq!(listed(main, Some("main")), Some(tip("main", "0b")));
        // A pattern goes for the end of a name too.
        let both = "0c\trefs/heads/refs/heads/main\n0b\trefs/heads/main";
        assert_eq!(listed(both, Some("main")), Some(tip("main", "0b")));
        assert_eq!(listed(both, Some("other")), None);
        // It is at a commit, but at no branch.
        assert_eq!(listed("0a\tHEAD", None), None);
        assert_eq!(listed("", None), None);
    }

    //= docs/apps.md#follow-a-branch
    //# A commit that fails is tried again at longer and longer intervals, up to an hour, and
    //# a newer one at once.
    #[tokio::test(start_paused = true)]
    async fn what_fails_is_tried_again_less_and_less() {
        let (now, pace) = (Instant::now(), Duration::from_mins(1));
        let first = Stuck::at(now, "0a".to_owned(), pace, None);
        let at = |minutes| now.checked_add(Duration::from_mins(minutes)).unwrap();
        assert!(first.holds(&tip("main", "0a"), now));
        assert!(!first.holds(&tip("main", "0b"), now), "a new commit");
        assert!(!first.holds(&tip("main", "0a"), at(1)));
        let second = Stuck::at(now, "0a".to_owned(), pace, Some(first));
        assert_eq!(second.until, at(2));
        let other = Stuck::at(now, "0b".to_owned(), pace, Some(second.clone()));
        assert_eq!(other.until, at(1));
        let last = (0..9).fold(second, |before, _| {
            Stuck::at(now, "0a".to_owned(), pace, Some(before))
        });
        assert_eq!(last.until, at(60));
        let slow = Stuck::at(now, "0a".to_owned(), 3 * LONGEST, None);
        assert_eq!(slow.until, at(180), "it is not tried more often");
    }

    //= docs/apps.md#follow-a-branch
    //# a commit is only put in place if one of the SSH keys in the file signed it, and it
    //# comes after the last one.
    #[tokio::test]
    async fn only_those_listed_have_a_say_and_only_forward() {
        let whole = tempfile::tempdir().unwrap();
        let folder = |name: &str| whole.path().join(name).to_str().unwrap().to_owned();
        let line = format!("shop --key k --repository u --folder {} -- b", folder("f"));
        let line = std::iter::once("follow".to_owned()).chain(line.split(' ').map(str::to_owned));
        let Ok(crate::args::Invocation::Follow(following)) = crate::args::parse(line) else {
            panic!("parses");
        };
        let copy = Copy::open(&following).await.unwrap();
        for name in ["hers", "his"] {
            let mut makes = std::process::Command::new("ssh-keygen");
            let makes = makes.args(["-q", "-t", "ed25519", "-N", "", "-f", &folder(name)]);
            assert!(makes.status().unwrap().success(), "{name}");
        }
        let hers = std::fs::read_to_string(folder("hers.pub")).unwrap();
        let signers = PathBuf::from(folder("signers"));
        std::fs::write(&signers, format!("me@git.example {hers}")).unwrap();
        std::fs::create_dir_all(&copy.tree).unwrap();
        let commit = async |signed: &str| {
            let _committed = copy
                .git(&[
                    "-c",
                    "user.name=me",
                    "-c",
                    "user.email=me@git.example",
                    "-c",
                    "gpg.format=ssh",
                    "-c",
                    "gpg.ssh.program=ssh-keygen",
                    "commit",
                    "--allow-empty",
                    "--message=new",
                    signed,
                ])
                .await
                .unwrap();
            copy.git(&["rev-parse", "HEAD"]).await.unwrap()
        };
        let by = |name: &str| format!("-S{}", folder(name));
        let unsigned = commit("--no-gpg-sign").await;
        let said = copy.vouched(&unsigned, &signers).await.unwrap_err();
        assert!(said.to_string().ends_with(NO_SIGNATURE), "{said}");
        let strange = commit(&by("his")).await;
        let refused = copy.vouched(&strange, &signers).await;
        assert!(
            matches!(refused, Err(Astray::Unsigned { .. })),
            "{refused:?}"
        );
        let older = commit(&by("hers")).await;
        copy.vouched(&older, &signers).await.unwrap();
        let newer = commit(&by("hers")).await;
        let place = async |at: &str| copy.git(&["update-ref", PLACED, at]).await;
        let _newer = place(&newer).await.unwrap();
        let back = copy.vouched(&older, &signers).await;
        assert!(matches!(back, Err(Astray::Backwards(..))), "{back:?}");
        let _older = place(&older).await.unwrap();
        copy.vouched(&newer, &signers).await.unwrap();
    }
}
