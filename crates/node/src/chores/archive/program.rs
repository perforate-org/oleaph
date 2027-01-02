//! Keeping the program that a node runs in the archive: a release reads no
//! archive of one long before it, and who restores it then needs that one.

use std::time::{Duration, SystemTime};

use oleaph_program::{Program, Programs};
use oleaph_raft::{Archive, Broken};
use tokio::task::JoinHandle;

use crate::chores::archive::bodies::is_recent;

/// How often a node notes which program it runs. The archive keeps one that is
/// not in use any more for as long as the moments it gives back, which is
/// longer.
const EVERY: Duration = Duration::from_secs(60 * 60);

/// A node's notes of the program it runs, one at a time.
#[derive(Debug)]
pub(super) struct Noting {
    program: Program,
    /// When the last began.
    last: Option<SystemTime>,
    going: Option<JoinHandle<Result<(), Broken>>>,
}

impl Noting {
    pub(super) const fn of(program: Program) -> Self {
        Self {
            program,
            last: None,
            going: None,
        }
    }

    /// Notes the program in `archive`, when the last time was long enough ago:
    /// what to say of that, if it failed.
    pub(super) async fn next(&mut self, archive: &Archive) -> Option<String> {
        let goes_on = |going: &JoinHandle<_>| !going.is_finished();
        if self.going.as_ref().is_some_and(goes_on) {
            return None;
        }
        let failed = match self.going.take() {
            Some(going) => match going.await {
                Ok(noted) => noted.err().map(|error| error.to_string()),
                Err(error) => Some(error.to_string()),
            },
            None => None,
        };
        let now = SystemTime::now();
        if !is_recent(self.last, now, EVERY) {
            self.last = Some(now);
            let (archive, program) = (archive.clone(), self.program.clone());
            self.going = Some(tokio::task::spawn_blocking(move || {
                archive.claim()?;
                Ok(Programs::of(archive.vault()).note(&program)?)
            }));
        }
        failed.map(|error| format!("archive: it may lack the program of this node: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_release::RELEASE;

    use super::*;

    async fn ended(noting: &Noting) {
        while noting
            .going
            .as_ref()
            .is_some_and(|going| !going.is_finished())
        {
            tokio::task::yield_now().await;
        }
    }

    //= docs/backup.md#restore-what-another-release-wrote
    //# nodes put the program that they run into the archive as well
    #[tokio::test]
    async fn a_node_notes_every_hour_which_program_it_runs() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("oleaph");
        std::fs::write(&path, "a program").unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let mut noting = Noting::of(Program::at(&path).unwrap());
        assert_eq!(noting.next(&archive).await, None);
        ended(&noting).await;
        assert_eq!(archive.vault().names("release").unwrap(), [RELEASE]);
        let programs = || Programs::of(archive.vault()).kept().unwrap();
        assert_eq!(programs().len(), 1);

        std::fs::remove_dir_all(root.path().join("archive")).unwrap();
        assert_eq!(noting.next(&archive).await, None);
        assert!(noting.going.is_none(), "not within the hour");
        assert_eq!(EVERY, Duration::from_hours(1));
        noting.last = noting.last.and_then(|last| last.checked_sub(EVERY));
        assert_eq!(noting.next(&archive).await, None);
        ended(&noting).await;
        assert_eq!(programs().len(), 1, "someone had cleared it");
    }

    #[tokio::test]
    async fn a_node_says_that_the_archive_lacks_its_program() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("oleaph");
        std::fs::write(&path, "a program").unwrap();
        // No archive lies in a file.
        let archive = Archive::new(path.clone());
        let mut noting = Noting::of(Program::at(&path).unwrap());
        assert_eq!(noting.next(&archive).await, None);
        ended(&noting).await;
        let said = noting.next(&archive).await.unwrap();
        assert!(
            said.starts_with("archive: it may lack the program"),
            "{said}"
        );
    }
}
