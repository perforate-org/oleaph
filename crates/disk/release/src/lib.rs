//! The release that files are of: those of one release are not read by
//! another that does not go together with it, by the rule that nodes follow when
//! they talk to each other ([`TOGETHER`]).
//!
//! ```text
//! <files>/release/<release>    a release that put files there
//! ```

use std::io;
use std::time::SystemTime;

use oleaph_vault::{Excerpt, Vault};

/// This release.
pub const RELEASE: &str = env!("CARGO_PKG_VERSION");

/// What this release and those that go together with it have in common.
///
/// It is the first two numbers, and what it is a trial of, if of any. What
/// releases write and say to one another carries no version of its own, so
/// any other release is turned down, rather than misread.
pub const TOGETHER: &str = concat!(
    "oleaph/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    "/",
    env!("CARGO_PKG_VERSION_PRE"),
);

/// Whether this release goes together with `release`: what it wrote, this one
/// reads.
fn goes_with(release: &str) -> bool {
    common(release).is_some_and(|common| common == TOGETHER)
}

/// The [`TOGETHER`] of `release`, unless it names none.
fn common(release: &str) -> Option<String> {
    let (numbers, trial) = release.split_once('-').unwrap_or((release, ""));
    let mut numbers = numbers.split('.');
    let (major, minor) = (numbers.next()?, numbers.next()?);
    Some(format!("oleaph/{major}.{minor}/{trial}"))
}

/// The folder that names the release.
const FOLDER: &str = "release";

/// Why files are not to be read by this release, or added to.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Foreign {
    /// Another wrote them.
    #[error("{at} is of Oleaph {by}, whose files Oleaph {RELEASE} does not read")]
    Other {
        /// Where they are.
        at: String,
        /// The release that wrote them.
        by: String,
    },
    /// Whatever wrote them did not name itself, as every release does.
    #[error(
        "{0} does not say which release of Oleaph wrote it, so Oleaph {RELEASE} does not read it"
    )]
    Unnamed(String),
    /// They cannot be read or written.
    #[error("the release that files are of: {0}")]
    Io(#[from] io::Error),
}

/// Has `files` be those of this release, before it puts any there: they
/// name it from then on, beside those that it goes together with.
///
/// Whether they hold anything yet, `is_used` tells, which the folder that names
/// releases is not to count for: it may be there before the first name is.
///
/// # Errors
///
/// When another release wrote them, or one that is not known, or they cannot
/// be read or written.
pub fn claim(files: &dyn Vault, is_used: impl FnOnce() -> io::Result<bool>) -> Result<(), Foreign> {
    if files.holds(FOLDER, RELEASE)? {
        return Ok(());
    }
    match check(files) {
        // Another node may name itself after this looked, and then put files.
        Err(Foreign::Unnamed(_)) if is_used()? => check(files)?,
        Ok(()) | Err(Foreign::Unnamed(_)) => {}
        Err(refused) => return Err(refused),
    }
    Ok(files.put(FOLDER, RELEASE, RELEASE.as_bytes())?)
}

/// Whether `files` hold anything besides the names of releases, for
/// [`claim`], where whatever is there is a release's.
///
/// # Errors
///
/// When they cannot be read.
pub fn is_used(files: &dyn Vault) -> io::Result<bool> {
    Ok(files.names("")?.iter().any(|folder| folder != FOLDER))
}

/// Checks that this release reads `files`.
///
/// # Errors
///
/// When another release wrote them, or one that is not known, or they cannot
/// be read.
pub fn check(files: &dyn Vault) -> Result<(), Foreign> {
    let named = files.names(FOLDER)?;
    let at = || files.place("", "").trim_end_matches('/').to_owned();
    if named.is_empty() {
        return Err(Foreign::Unnamed(at()));
    }
    let other = named.into_iter().find(|release| !goes_with(release));
    other.map_or(Ok(()), |by| Err(Foreign::Other { at: at(), by }))
}

/// When this release first named itself in `files`, if it did and they can
/// tell.
///
/// # Errors
///
/// When they cannot be read.
pub fn since(files: &dyn Vault) -> io::Result<Option<SystemTime>> {
    let named = files.dated(FOLDER)?;
    let ours = named.into_iter().find(|(release, _)| release == RELEASE);
    Ok(ours.map(|(_, since)| since))
}

/// Adds what names the release of `files` to `excerpt`, which is of that
/// release too.
///
/// # Errors
///
/// When they cannot be read.
pub fn add(files: &dyn Vault, excerpt: &mut Excerpt) -> io::Result<()> {
    for release in files.names(FOLDER)? {
        if let Some(bytes) = files.get(FOLDER, &release)? {
            excerpt.add_as(FOLDER, release, bytes);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oleaph_vault::Directory;

    fn files() -> (tempfile::TempDir, Directory) {
        let root = tempfile::tempdir().unwrap();
        let files = Directory::new(root.path().to_owned());
        (root, files)
    }

    #[test]
    fn files_are_of_the_release_that_claimed_them_first() {
        let (_root, files) = files();
        assert!(matches!(check(&files), Err(Foreign::Unnamed(_))));
        claim(&files, || Ok(false)).unwrap();
        check(&files).unwrap();
        assert_eq!(files.names(FOLDER).unwrap(), [RELEASE]);
        claim(&files, || panic!("they are named")).unwrap();
    }

    #[test]
    fn files_tell_since_when_they_are_of_this_release() {
        let (_root, files) = files();
        assert_eq!(since(&files).unwrap(), None, "of none yet");
        files.put(FOLDER, "7.7.0-alpha.1", b"").unwrap();
        assert_eq!(since(&files).unwrap(), None, "of another");
        files.put(FOLDER, RELEASE, RELEASE.as_bytes()).unwrap();
        let named = files.dated(FOLDER).unwrap();
        let ours = named.iter().find(|(release, _)| release == RELEASE);
        assert_eq!(since(&files).unwrap(), ours.map(|(_, since)| *since));
    }

    #[test]
    fn some_of_the_files_are_of_the_same_release() {
        let (_root, files) = files();
        claim(&files, || Ok(false)).unwrap();
        let mut some = Excerpt::default();
        add(&files, &mut some).unwrap();
        let named: Vec<_> = some.files().collect();
        assert_eq!(named, [(FOLDER, RELEASE, Some(RELEASE.as_bytes()))]);
    }

    #[test]
    fn files_of_another_release_are_left_alone() {
        let (root, files) = files();
        files.put(FOLDER, "7.7.0-alpha.1", b"").unwrap();
        let at = root.path().display();
        let told =
            format!("{at} is of Oleaph 7.7.0-alpha.1, whose files Oleaph {RELEASE} does not read");
        assert_eq!(check(&files).unwrap_err().to_string(), told);
        let claimed = claim(&files, || Ok(false));
        assert_eq!(claimed.unwrap_err().to_string(), told);
        assert_eq!(files.names(FOLDER).unwrap(), ["7.7.0-alpha.1"]);
    }

    #[test]
    fn files_of_no_release_are_not_taken_for_this_ones() {
        let (_root, files) = files();
        let claimed = claim(&files, || Ok(true));
        assert!(matches!(claimed, Err(Foreign::Unnamed(_))), "{claimed:?}");
        assert!(files.names(FOLDER).unwrap().is_empty());
    }

    #[test]
    fn files_that_a_release_began_to_claim_are_nobodys_yet() {
        let (root, files) = files();
        assert!(!is_used(&files).unwrap());
        // It stopped before it put its name there.
        std::fs::create_dir_all(root.path().join(FOLDER)).unwrap();
        assert!(!is_used(&files).unwrap());
        claim(&files, || is_used(&files)).unwrap();
        assert!(!is_used(&files).unwrap());
        files.put("log", "a", b"").unwrap();
        assert!(is_used(&files).unwrap());
    }

    #[test]
    fn a_node_claims_what_another_began_to_fill_meanwhile() {
        let (_root, files) = files();
        let other = || claim(&files, || Ok(false)).map_err(io::Error::other);
        claim(&files, || other().map(|()| true)).unwrap();
    }

    #[test]
    fn a_release_goes_with_itself_and_with_no_other_pair_of_numbers() {
        assert!(goes_with(RELEASE));
        for other in ["7.7.7", "7.7", "oleaph", ""] {
            assert!(!goes_with(other), "{other}");
        }
    }

    //= docs/install.md#which-versions-go-together
    //# Nodes talk to each other, and clients to nodes, only if the first two
    //# numbers of their versions are the same. A trial version, such as
    //# `0.1.0-alpha.1`, talks only to the very same one.
    #[test]
    fn releases_go_together_by_two_numbers_and_trials_only_with_themselves() {
        let common = |release| common(release).unwrap();
        assert_eq!(common("0.1.0"), "oleaph/0.1/");
        assert_eq!(common("0.1.0"), common("0.1.7"));
        assert_ne!(common("0.1.0"), common("0.2.0"));
        assert_ne!(common("0.1.0"), common("1.1.0"));
        assert_ne!(common("0.1.0-alpha.1"), common("0.1.0-alpha.2"));
        assert_ne!(common("0.1.0-alpha.1"), common("0.1.0"));
    }
}
