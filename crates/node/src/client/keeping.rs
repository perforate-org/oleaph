//! Copying the buckets of a space elsewhere, and bringing them back.

use std::fmt;
use std::io::{self, Write as _};
use std::time::{Duration, SystemTime};

use oleaph_join::resolve;
use oleaph_keeper::{Archiving, Brought, Copies, Holds, Identity, Keeper, Kept, Report};
use oleaph_objects::{
    Catalog, Copied as Fared, Copying, Keys, ObjectKey, PlaceName, Refused, Store,
};
use oleaph_raft::Deadline;
use tokio::time::MissedTickBehavior;

use crate::NodeError;
use crate::args::archival::moment::Moment;
use crate::args::keeping::{Assigning, Bringing, Copied, Pace, Rounds, Showing, Target};
use crate::charter::past::restore;
use crate::client::keeping::archivist::Archivist;
pub(super) use crate::client::keeping::archivist::off;

mod archivist;
pub mod copies;
mod last;

/// Has a bucket copied to where `assigning` tells, if it does, and says where
/// it is copied to.
///
/// # Errors
///
/// When it cannot join the cluster, or there is no such bucket.
pub async fn keep(assigning: &Assigning) -> Result<String, NodeError> {
    let joining = assigning.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let space = resolve(&client, joining.space()).await?;
    let catalog = Catalog::new(Keys::of(&client, space));
    let (copying, bucket) = (Copying::of(&catalog), assigning.bucket());
    if let Some(places) = assigning.told() {
        copying.keep(bucket, places).await.map_err(refused)?;
    }
    let places = copying.places(bucket).await.map_err(refused)?;
    let mut lines = Vec::new();
    for place in places {
        let copied = copying.copied(bucket, &place).await.map_err(refused)?;
        lines.push(copied.map_or_else(
            || format!("{bucket} at {place}: not copied yet"),
            |copied| format!("{bucket} at {place}: {}", Told(&copied)),
        ));
    }
    if lines.is_empty() {
        lines.push(format!("{bucket}: copied nowhere"));
    }
    Ok(lines.join("\n"))
}

/// Copies the buckets of a space, or an archive, as `rounds` tells: once, and says how
/// each fared, or again and again until the process ends, each time showing
/// it.
///
/// # Errors
///
/// When the places cannot be told, it cannot join the cluster, or, told to
/// copy once, something is not copied to a place.
pub async fn keeper(rounds: &Rounds) -> Result<String, NodeError> {
    let places = rounds.places().open()?;
    match rounds.copied() {
        Copied::Buckets(joining) => {
            let (_endpoint, client) = joining.entry().join().await?;
            let space = resolve(&client, joining.space()).await?;
            let catalog = Catalog::new(Keys::of(&client, space));
            let named = joining.space().to_string();
            turn(Keeper::new(catalog, named, places), rounds.pace()).await
        }
        Copied::Archive(place, name) => {
            let archiving = Archiving::new(name.clone(), places);
            let archive = place.read()?;
            turn(Archivist { archiving, archive }, rounds.pace()).await
        }
    }
}

/// Something that copies in rounds.
trait Turns {
    /// Does a round as of `now`, and says how it fared: an error when
    /// something is not copied to a place.
    async fn turn(&mut self, now: SystemTime) -> Result<Result<String, String>, NodeError>;

    /// Until when each place is paid for, of those that know.
    async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)>;
}

impl<S: Store> Turns for Keeper<S> {
    async fn turn(&mut self, now: SystemTime) -> Result<Result<String, String>, NodeError> {
        Ok(told(&self.round(now).await.map_err(refused)?))
    }

    async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)> {
        Self::paid(self).await
    }
}

/// Has `turns` do its rounds at `pace`, as [`keeper`] says.
async fn turn(mut turns: impl Turns, pace: Pace) -> Result<String, NodeError> {
    let pace = match pace {
        Pace::Once => {
            let now = SystemTime::now();
            let told = turns.turn(now).await?;
            let unpaid = unpaid(turns.paid().await, now);
            return told
                .map(|shown| shown + &unpaid)
                .map_err(|shown| NodeError::Uncopied(shown + &unpaid));
        }
        Pace::Every(pace) => pace,
    };
    let mut starts = tokio::time::interval(pace);
    starts.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let _start = starts.tick().await;
        // What fails now is tried again: the next round copies what this one
        // did not.
        let now = SystemTime::now();
        match turns.turn(now).await {
            Ok(told) => {
                let shown = told.unwrap_or_else(|shown| shown);
                let unpaid = unpaid(turns.paid().await, now);
                writeln!(io::stdout(), "{shown}{unpaid}")?;
            }
            Err(error) => writeln!(io::stderr(), "oleaph: {error}")?,
        }
    }
}

/// Shows the copies at the places `showing` names.
///
/// # Errors
///
/// When the places cannot be told, or one cannot be read.
pub async fn kept(showing: &Showing) -> Result<String, NodeError> {
    let copies = Copies::at(showing.places().open()?);
    let kept = copies.list(showing.at().map(objects_moment)).await?;
    if kept.is_empty() {
        return Ok("no copies".to_owned());
    }
    let lines = kept.iter().map(|kept| Told(kept).to_string());
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

/// Brings back the copy `bringing` names.
///
/// # Errors
///
/// When the places cannot be told, it cannot join the cluster, no place has
/// the copy, the bucket or the archive cannot be written, or not every file of
/// the archive comes back.
pub async fn bring(bringing: &Bringing) -> Result<String, NodeError> {
    let from = bringing.from();
    let copies = Copies::at(from.places().open()?);
    let copy = (bringing.copy(), from.at().map(objects_moment));
    match bringing.to() {
        Target::Bucket(joining, bucket) => {
            let (_endpoint, client) = joining.entry().join().await?;
            let space = resolve(&client, joining.space()).await?;
            let catalog = Catalog::new(Keys::of(&client, space));
            let to = (&catalog, bucket);
            let brought = copies.bring(copy, to, SystemTime::now()).await?;
            Ok(format!("{bucket}: {}", Told(&brought)))
        }
        Target::Archive(place) => {
            let archive = place.open()?;
            let brought = copies.bring_archive(copy, archive.shared()).await?;
            let shown = Told(&brought).to_string();
            if !brought.lacking.is_empty() || !brought.differing.is_empty() {
                return Err(NodeError::Unbrought(shown));
            }
            let covered = off(move || restore::covered(archive)).await??;
            Ok(format!("{shown}\nit gives back {covered}"))
        }
    }
}

/// The error of a space whose buckets answered with `refused`.
fn refused(refused: Refused) -> NodeError {
    NodeError::Kept(refused.into())
}

/// `at`, as objects tell moments.
const fn objects_moment(at: Moment) -> oleaph_objects::Moment {
    oleaph_objects::Moment::from_millis(at.deadline().millis())
}

/// `at`, as an operator reads it.
const fn read_moment(at: oleaph_objects::Moment) -> Moment {
    Moment::at(Deadline::from_millis(at.millis()))
}

/// How the buckets of `reports` fared, a line for each place of each, and for
/// each file found lost or damaged there: an error when one is not copied.
fn told(reports: &[Report]) -> Result<String, String> {
    let fared = || {
        let places = reports
            .iter()
            .map(|report| (&report.bucket, &report.places));
        places.flat_map(|(bucket, places)| places.iter().map(move |fared| (bucket, fared)))
    };
    let lines = fared().map(|(bucket, (place, fared))| match fared {
        Ok(copied) => format!("{bucket} at {place}: {}", Told(copied)),
        Err(trouble) => format!("{bucket} at {place}: not copied: {trouble}"),
    });
    let found = reports.iter().flat_map(|report| {
        let found = report.found.iter();
        found.map(|finding| format!("{} at {}", report.bucket, finding))
    });
    let shown = lines.chain(found).collect::<Vec<_>>().join("\n");
    if fared().any(|(_, (_, fared))| fared.is_err()) {
        Err(shown)
    } else if shown.is_empty() {
        Ok("no bucket is to be copied".to_owned())
    } else {
        Ok(shown)
    }
}

/// How long before a place is paid for no more its keeper begins to say so.
const SOON: Duration = Duration::from_secs(60 * 24 * 60 * 60);

/// A line for each place of `paid` that is not paid for long as of `now`, each
/// after a line break.
fn unpaid(paid: Vec<(PlaceName, io::Result<SystemTime>)>, now: SystemTime) -> String {
    let lines = paid.into_iter().filter_map(|(place, paid)| match paid {
        Ok(until) if until.duration_since(now).is_ok_and(|left| left > SOON) => None,
        Ok(until) => {
            let until = read_moment(oleaph_objects::Moment::of(until));
            Some(format!("\n{place} is paid for until {until}: pay in more"))
        }
        Err(error) => Some(format!("\n{place} may be paid for or not: {error}")),
    });
    lines.collect()
}

/// Something, as an operator is told of it.
struct Told<'a, T>(&'a T);

impl fmt::Display for Told<'_, Fared> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Fared {
            through,
            objects,
            bytes,
            lacking,
            ..
        } = self.0;
        let through = read_moment(*through);
        write!(f, "{objects} objects, {bytes} bytes, as of {through}")?;
        if *lacking > 0 {
            write!(f, ", without {lacking} whose bodies could not be read")?;
        }
        Ok(())
    }
}

impl fmt::Display for Told<'_, Holds> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let holds = self.0;
        let through = read_moment(holds.through);
        let what = match holds.of {
            Identity::Archive { .. } => "files",
            Identity::Bucket { .. } | _ => "objects",
        };
        let (objects, bytes) = (holds.objects, holds.bytes);
        write!(f, "{objects} {what}, {bytes} bytes, as of {through}")
    }
}

impl fmt::Display for Told<'_, Kept> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Kept {
            place, copy, holds, ..
        } = self.0;
        write!(f, "{copy} at {place}: ")?;
        match holds {
            Ok(holds) => {
                write!(f, "{}, {}", holds.of, Told(holds))?;
                write!(f, "{}", Without(&holds.lacking))
            }
            Err(error) => write!(f, "{error}"),
        }
    }
}

impl fmt::Display for Told<'_, Brought> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let brought = self.0;
        let place: &PlaceName = &brought.place;
        write!(
            f,
            "{} objects put, {} there already, as of {} at {place}",
            brought.put,
            brought.there,
            read_moment(brought.through)
        )?;
        if !brought.differing.is_empty() {
            write!(
                f,
                "\nkept as they were, unlike the copy:{}",
                Each(&brought.differing)
            )?;
        }
        write!(f, "{}", Without(&brought.lacking))
    }
}

/// Objects that a copy lacks, if any.
struct Without<'a>(&'a [ObjectKey]);

impl fmt::Display for Without<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return Ok(());
        }
        write!(f, "\nwithout their bodies:{}", Each(self.0))
    }
}

/// Keys, a line for each.
struct Each<'a>(&'a [ObjectKey]);

impl fmt::Display for Each<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|key| write!(f, "\n  {}", key.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_client::ChunkName;
    use oleaph_keeper::{Archiving, Copies, Files, Keeper, Place};
    use oleaph_objects::{BucketName, Catalog, Copying, Memory, Upload, When};
    use oleaph_raft::Archive;
    use oleaph_vault::{Directory, Ranged, Vault};

    use super::archivist::Archivist;
    use super::{SOON, Told, objects_moment, told, turn, unpaid};
    use crate::NodeError;
    use crate::args::archival::moment::Moment;
    use crate::args::keeping::Pace;

    /// A minute into 2027, and how it reads.
    const NOW: Duration = Duration::from_secs(1_798_761_660);
    const READ: &str = "2027-01-01T00:01:00.000000000Z";

    /// Puts `body` at `key` of the bucket `photos` of `catalog`.
    async fn put(catalog: &Catalog<Memory>, key: &str, body: &[u8]) {
        let to = (&"photos".parse().unwrap(), &key.parse().unwrap());
        let upload = Upload::of(body.to_vec());
        let put = catalog.put(to, upload, When::Always, SystemTime::UNIX_EPOCH);
        let _entry = put.await.unwrap();
    }

    #[test]
    fn moments_read_alike_on_the_command_line_and_in_a_copy() {
        let at: Moment = "2027-01-01T00:01:00.0425Z".parse().unwrap();
        let millis = u64::try_from(NOW.as_millis()).unwrap() + 42;
        assert_eq!(objects_moment(at).millis(), millis);
    }

    //= docs/copies.md#copy-to-filecoin
    //# When the deposit runs out within 60 days, the keeper says so every
    //# round.
    #[test]
    fn an_operator_is_told_in_time_to_pay() {
        let now = SystemTime::UNIX_EPOCH + NOW;
        let told = |paid| unpaid(vec![("here".parse().unwrap(), paid)], now);
        assert_eq!(told(Ok(now + SOON + Duration::from_secs(1))), "");
        let read = READ.replace("01-01T", "03-02T");
        let soon = format!("\nhere is paid for until {read}: pay in more");
        assert_eq!(told(Ok(now + SOON)), soon);
        let gone = told(Ok(now - Duration::from_secs(60)));
        assert!(gone.contains("until 2027-01-01T00:00:00"), "{gone}");
        let error = told(Err(io::Error::other("no answer")));
        assert_eq!(error, "\nhere may be paid for or not: no answer");
    }

    /// A directory that was paid for until 1970.
    #[derive(Debug)]
    struct Owing(Directory);

    impl Vault for Owing {
        fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
            self.0.put(folder, name, bytes)
        }

        fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
            self.0.get(folder, name)
        }

        fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
            self.0.holds(folder, name)
        }

        fn names(&self, folder: &str) -> io::Result<Vec<String>> {
            self.0.names(folder)
        }

        fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
            self.0.dated(folder)
        }

        fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
            self.0.remove(folder, name)
        }

        fn place(&self, folder: &str, name: &str) -> String {
            self.0.place(folder, name)
        }
    }

    impl Ranged for Owing {
        fn part(&self, folder: &str, name: &str, range: (u64, u64)) -> io::Result<Option<Vec<u8>>> {
            self.0.part(folder, name, range)
        }

        fn settle(&self) -> io::Result<()> {
            self.0.settle()
        }

        fn paid(&self) -> io::Result<Option<SystemTime>> {
            Ok(Some(SystemTime::UNIX_EPOCH))
        }
    }

    //= docs/copies.md#copy-to-filecoin
    //# When the deposit runs out within 60 days, the keeper says so every
    //# round.
    #[tokio::test]
    async fn a_round_tells_of_a_place_that_is_not_paid_for() {
        let dir = tempfile::tempdir().unwrap();
        let places = || {
            let vault = Arc::new(Owing(Directory::new(dir.path().join("here"))));
            let ring = Arc::new("01".repeat(32).parse().unwrap());
            vec![Place::new(Files::new("here".parse().unwrap(), vault), ring)]
        };
        let owes = "\nhere is paid for until 1970-01-01T00:00:00.000000000Z: pay in more";
        let catalog = Catalog::new(Memory::default());
        let keeper = Keeper::new(catalog, "app".to_owned(), places());
        let shown = turn(keeper, Pace::Once).await.unwrap();
        assert_eq!(shown, format!("no bucket is to be copied{owes}"));

        let archivist = Archivist {
            archiving: Archiving::new("tokyo".to_owned(), places()),
            archive: Archive::new(dir.path().join("archive")),
        };
        let NodeError::Uncopied(told) = turn(archivist, Pace::Once).await.unwrap_err() else {
            panic!("nothing to copy yet");
        };
        assert!(
            told.starts_with("the archive at here: not copied: "),
            "{told}"
        );
        assert!(told.ends_with(owes), "{told}");
    }

    /// The place `here`, which is `dir`.
    fn here(dir: &std::path::Path) -> Vec<Place> {
        let vault = Arc::new(Directory::new(dir.to_owned()));
        let ring = Arc::new("01".repeat(32).parse().unwrap());
        vec![Place::new(Files::new("here".parse().unwrap(), vault), ring)]
    }

    #[tokio::test]
    async fn an_operator_is_told_what_a_place_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let (now, photos): (_, BucketName) =
            (SystemTime::UNIX_EPOCH + NOW, "photos".parse().unwrap());
        let store = Memory::default();
        let catalog = Catalog::new(store.clone());
        catalog.create(&photos, now).await.unwrap();
        put(&catalog, "short", b"short").await;
        let places = ["here".parse().unwrap()].into();
        Copying::of(&catalog).keep(&photos, &places).await.unwrap();
        let mut keeper = Keeper::new(Catalog::new(store), "app".to_owned(), here(dir.path()));
        let _first = keeper.round(now).await.unwrap();
        let copies = dir.path().join("copy");
        let [copy] = [std::fs::read_dir(copies).unwrap().next().unwrap().unwrap()];
        let bundles = copy.path().join("bundle");
        let [bundle] = [std::fs::read_dir(bundles).unwrap().next().unwrap().unwrap()];
        std::fs::write(bundle.path(), b"").unwrap();
        let month = Duration::from_secs(30 * 24 * 60 * 60);
        let told = told(&keeper.round(now + month).await.unwrap()).unwrap();
        let (fared, found) = told.split_once('\n').unwrap();
        assert_eq!(
            fared,
            format!(
                "photos at here: 1 objects, 5 bytes, as of {}",
                READ.replace("01-01T", "01-31T")
            )
        );
        let file = bundle.path();
        let file = file.strip_prefix(dir.path()).unwrap().display();
        let start = format!("photos at here: {file} was lost or damaged: no other place has it");
        assert!(found.starts_with(&start), "{found}");
    }

    #[tokio::test]
    async fn an_operator_is_told_what_is_copied_and_what_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let (now, photos): (_, BucketName) =
            (SystemTime::UNIX_EPOCH + NOW, "photos".parse().unwrap());
        let here = || here(dir.path());
        let store = Memory::default();
        let catalog = Catalog::new(store.clone());
        catalog.create(&photos, now).await.unwrap();
        let mut keeper = Keeper::new(Catalog::new(store.clone()), "app".to_owned(), here());
        assert_eq!(told(&[]), Ok("no bucket is to be copied".to_owned()));
        put(&catalog, "short", b"short").await;
        let places = ["here".parse().unwrap()].into();
        Copying::of(&catalog).keep(&photos, &places).await.unwrap();
        let whole = format!("photos at here: 1 objects, 5 bytes, as of {READ}");
        assert_eq!(told(&keeper.round(now).await.unwrap()), Ok(whole.clone()));

        let long = vec![7; 100_000];
        put(&catalog, "long", &long).await;
        store.lose(ChunkName::of(&long));
        let both = ["gone".parse().unwrap(), "here".parse().unwrap()].into();
        Copying::of(&catalog).keep(&photos, &both).await.unwrap();
        let later = now + Duration::from_secs(1);
        let read = READ.replace(":00.", ":01.");
        assert_eq!(
            told(&keeper.round(later).await.unwrap()),
            Err(format!(
                "photos at gone: not copied: the keeper knows no such place\n\
                 photos at here: 1 objects, 5 bytes, as of {read}, \
                 without 1 whose bodies could not be read"
            ))
        );

        let copies = Copies::at(here());
        let kept = copies.list(None).await.unwrap();
        let [kept] = kept.as_slice() else {
            panic!("one copy: {kept:?}");
        };
        let copy = &kept.copy;
        assert_eq!(
            Told(kept).to_string(),
            format!(
                "{copy} at here: photos of app, 1 objects, 5 bytes, as of {read}\n\
                 without their bodies:\n  long"
            )
        );
        let other = Catalog::new(Memory::default());
        other.create(&photos, now).await.unwrap();
        put(&other, "short", b"other").await;
        let brought = copies.bring((copy, None), (&other, &photos), now).await;
        assert_eq!(
            Told(&brought.unwrap()).to_string(),
            format!(
                "0 objects put, 0 there already, as of {read} at here\n\
                 kept as they were, unlike the copy:\n  short\n\
                 without their bodies:\n  long"
            )
        );

        let pages = dir.path().join("copy").join(copy).join("page");
        for page in std::fs::read_dir(&pages).unwrap() {
            std::fs::write(page.unwrap().path(), b"").unwrap();
        }
        let damaged = copies.list(None).await.unwrap();
        let shown = Told(damaged.first().unwrap()).to_string();
        assert!(
            shown.contains("at here: none of its pages opens"),
            "{shown}"
        );
    }
}
