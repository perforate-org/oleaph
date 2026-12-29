//! What git tells of the checkout that a command is run in.

use std::process::Command;

use oleaph_jobs::{Trigger, Unnamed};

use crate::args::project::keyed::Checkout;

/// The checkout does not tell what a machine built from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Untraced {
    /// It is none, or has no commit.
    #[error("which commit was built? The folder is no checkout of a git repository")]
    Commitless,
    /// It is of a commit that is no branch's and has no tag.
    #[error("which branch was built? Name it with --branch: git has none checked out")]
    Branchless,
    /// It has no remote that is called `origin`.
    #[error("which repository? Name it with --repository: there is no remote `origin`")]
    Remoteless,
    /// It tells an empty name.
    #[error(transparent)]
    Unnamed(#[from] Unnamed),
}

/// The checkout in the folder that a command is run in.
#[derive(Debug)]
pub(super) struct Here;

/// What git says to `args`, if it says anything.
pub(super) fn git(args: &[&str]) -> Option<String> {
    let told = Command::new("git").args(args).output().ok()?;
    let said = String::from_utf8_lossy(&told.stdout);
    let said = said.trim();
    (told.status.success() && !said.is_empty()).then(|| said.to_owned())
}

/// The URL of the remote `origin`.
pub(super) fn origin() -> Option<String> {
    git(&["remote", "get-url", "origin"])
}

/// `url` without the name and the password that it may hold, as it is told to
/// others.
pub(super) fn bare(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let host = rest.split('/').next().unwrap_or_default();
    let secret = host.rfind('@').map_or(0, |at| at.saturating_add(1));
    let rest = rest.get(secret..).unwrap_or_default();
    format!("{scheme}://{rest}")
}

impl Checkout for Here {
    type Error = Untraced;

    fn repository(&self) -> Result<String, Untraced> {
        let origin = origin().ok_or(Untraced::Remoteless)?;
        Ok(bare(&origin))
    }

    fn code(&self) -> Result<Trigger, Untraced> {
        let branch = git(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let tag = || git(&["describe", "--tags", "--exact-match", "HEAD"]);
        let code = branch.map(Trigger::Branch);
        let code = code.or_else(|| tag().map(Trigger::Tag));
        code.ok_or(Untraced::Branchless)
    }

    fn commit(&self) -> Result<String, Untraced> {
        git(&["rev-parse", "HEAD"]).ok_or(Untraced::Commitless)
    }
}

#[cfg(test)]
mod tests {
    use super::{bare, git};

    #[test]
    fn git_says_nothing_of_what_is_not_there() {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path().to_str().unwrap();
        assert!(git(&["-C", at, "init"]).is_some());
        // It fails, but says what it was asked.
        assert_eq!(git(&["-C", at, "rev-parse", "HEAD"]), None);
        // It has nothing to say.
        assert_eq!(git(&["-C", at, "for-each-ref"]), None);
    }

    #[test]
    fn a_url_is_told_without_what_is_secret() {
        for (url, told) in [
            ("https://git.example/shop", "https://git.example/shop"),
            (
                "https://me:hush@git.example/shop",
                "https://git.example/shop",
            ),
            ("https://hush@git.example/a@b", "https://git.example/a@b"),
            ("https://me:hu@sh@git.example", "https://git.example"),
            ("git@git.example:me/shop", "git@git.example:me/shop"),
            ("rad://z3gqc", "rad://z3gqc"),
        ] {
            assert_eq!(bare(url), told);
        }
    }
}
