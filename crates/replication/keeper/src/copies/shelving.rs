//! Putting what a copy holds in a bucket.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::ChunkName;
use oleaph_objects::{
    BucketName, Catalog, Contents, Entry, Filling, Moment, ObjectKey, Refused, Store, Upload,
    Uploads, When,
};

use crate::copies::{Fate, Source, Target};
use crate::page::{Laid, Object};
use crate::place::aside;
use crate::trouble::Trouble;

/// A copy being put in a bucket.
#[derive(Debug)]
pub(super) struct Shelving<'c, S> {
    pub catalog: &'c Catalog<S>,
    pub bucket: &'c BucketName,
    pub source: Arc<Source>,
    pub now: SystemTime,
}

/// A chunk that no place holds whole.
#[derive(Debug, Clone, Copy)]
struct Lost;

impl<S: Store> Target for Shelving<'_, S> {
    async fn object(&self, key: &ObjectKey, object: &Object) -> Result<Fate, Trouble> {
        let contents = Contents::of(self.catalog);
        if let Some(entry) = contents.object(self.bucket, key).await? {
            return Ok(if object.is_of(&entry) {
                Fate::There
            } else {
                Fate::Differs
            });
        }
        let upload = Upload::of(Vec::new()).typed(object.content_type.clone());
        let noting = |on: Upload, (name, value): &(String, String)| on.noting(name, value);
        let upload = object.metadata.iter().fold(upload, noting);
        let put = match &object.laid {
            Laid::Whole(chunks) => {
                let mut filling = self.catalog.filling((self.bucket, key)).await?;
                match self.fill(&mut filling, chunks).await? {
                    Ok(()) => {
                        let at = moment(object.created);
                        let finish = self.catalog.finish(filling, upload, When::Absent, at);
                        Ok(finish.await)
                    }
                    Err(lost) => Err(lost),
                }
            }
            Laid::Parts(parts) => self.parts((key, object.created), upload, parts).await?,
        };
        match put {
            Ok(Ok(_)) => Ok(Fate::Put),
            // Another was put there since.
            Ok(Err(Refused::Precondition)) => Ok(Fate::Differs),
            Ok(Err(refused)) => Err(refused.into()),
            Err(Lost) => Ok(Fate::Lacks),
        }
    }
}

impl<S: Store> Shelving<'_, S> {
    /// Puts an object of `parts` made at `created`, unless one is there.
    async fn parts(
        &self,
        (key, created): (&ObjectKey, Moment),
        upload: Upload,
        parts: &[(std::num::NonZeroU16, Vec<ChunkName>)],
    ) -> Result<Result<Result<Entry, Refused>, Lost>, Trouble> {
        let uploads = Uploads::of(self.catalog);
        let id = uploads.begin((self.bucket, key), upload, self.now).await?;
        let at = (self.bucket, key, id);
        let mut put = Vec::new();
        for (number, chunks) in parts {
            let mut filling = uploads.part(at, *number).await?;
            if let Err(lost) = self.fill(&mut filling, chunks).await? {
                uploads.abort(at).await?;
                return Ok(Err(lost));
            }
            let tag = uploads.finish_part(filling, (id, *number), self.now);
            put.push((*number, tag.await?));
        }
        let created = moment(created);
        let done = uploads.complete(at, &put, When::Absent, created).await;
        if done.is_err() {
            uploads.abort(at).await?;
        }
        Ok(Ok(done))
    }

    /// Gives `filling` the bytes of `chunks`.
    async fn fill(
        &self,
        filling: &mut Filling,
        chunks: &[ChunkName],
    ) -> Result<Result<(), Lost>, Trouble> {
        for name in chunks {
            let (source, name) = (Arc::clone(&self.source), *name);
            let Some(bytes) = aside(move || source.chunk(&name)).await?? else {
                return Ok(Err(Lost));
            };
            self.catalog.fill(filling, &bytes).await?;
        }
        Ok(Ok(()))
    }
}

/// `moment` as a time of the system's clock.
fn moment(moment: Moment) -> SystemTime {
    let since = Duration::from_millis(moment.millis());
    SystemTime::UNIX_EPOCH
        .checked_add(since)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}
