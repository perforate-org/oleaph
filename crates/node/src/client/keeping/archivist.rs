//! Rounds of copying an archive.

use std::io;
use std::time::SystemTime;

use oleaph_keeper::{Archiving, Filing, Trouble};
use oleaph_objects::PlaceName;
use oleaph_raft::Archive;

use crate::NodeError;
use crate::client::keeping::last::last;
use crate::client::keeping::{Told, Turns, objects_moment};

/// Whoever copies what of an archive gives its last moment back.
#[derive(Debug)]
pub(super) struct Archivist {
    pub archiving: Archiving,
    pub archive: Archive,
}

/// Runs `work`, which waits for files, where that holds up nothing else.
pub(in crate::client) async fn off<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}

impl Turns for Archivist {
    async fn turn(&mut self, now: SystemTime) -> Result<Result<String, String>, NodeError> {
        let due = self.archiving.due(now).await;
        if due.is_none() {
            return Ok(told(&due.put_off(|| Trouble::NotYet), &[]));
        }
        let archive = self.archive.clone();
        let Some(last) = off(move || last(&archive)).await?? else {
            return Ok(told(&due.put_off(|| Trouble::NotYet), &[]));
        };
        let what = (self.archive.shared(), last.files, objects_moment(last.at));
        let filing = self.archiving.copy(due, what, now).await;
        Ok(told(&filing, &last.doubts))
    }

    async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)> {
        self.archiving.paid().await
    }
}

/// How `filing` fared, a line for each place, for each file found lost or
/// damaged there and for each of `doubts`: an error when a place has no copy
/// of now.
fn told(filing: &Filing, doubts: &[String]) -> Result<String, String> {
    let lines = filing.places.iter().map(|(place, fared)| match fared {
        Ok(holds) => format!("{} at {place}: {}", holds.of, Told(holds)),
        Err(trouble) => format!("the archive at {place}: not copied: {trouble}"),
    });
    let found = filing.found.iter().map(ToString::to_string);
    let doubts = doubts.iter().map(|doubt| format!("the archive: {doubt}"));
    let shown = lines.chain(found).chain(doubts);
    let shown = shown.collect::<Vec<_>>().join("\n");
    if filing.places.iter().any(|(_, fared)| fared.is_err()) {
        Err(shown)
    } else {
        Ok(shown)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_keeper::{Archiving, Files, Place, Trouble};
    use oleaph_objects::Moment;
    use oleaph_vault::{Directory, Excerpt, Vault};

    use super::told;

    #[tokio::test]
    async fn an_operator_is_told_what_of_an_archive_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| Arc::new(Directory::new(dir.path().join(name)));
        let ring = Arc::new("01".repeat(32).parse().unwrap());
        let nas = Files::new("nas".parse().unwrap(), at("nas"));
        let mut archiving = Archiving::new("tokyo".to_owned(), vec![Place::new(nas, ring)]);
        // The start of 2027.
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_761_600);
        let due = archiving.due(now).await;
        assert_eq!(
            told(&due.put_off(|| Trouble::NotYet), &[]),
            Err(
                "the archive at nas: not copied: the archive holds no moment to copy yet: \
                 it does a few rounds later"
                    .to_owned()
            )
        );
        let mut files = Excerpt::default();
        files.add_as("mark", "1".to_owned(), b"mark".to_vec());
        let vault: Arc<dyn Vault> = at("archive");
        let still = archiving.due(now).await;
        let what = (vault, files, Moment::of(now));
        let filing = archiving.copy(still, what, now).await;
        let whole = "the archive of tokyo at nas: 1 files, 4 bytes, \
                     as of 2027-01-01T00:00:00.000000000Z";
        assert_eq!(told(&filing, &[]), Ok(whole.to_owned()));
        let doubted = told(&filing, &["s1 is odd".to_owned()]);
        assert_eq!(doubted, Ok(format!("{whole}\nthe archive: s1 is odd")));
    }
}
