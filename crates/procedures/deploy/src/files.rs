//! Puts the files of a build where they go, in the forms that browsers are
//! sent.

use std::collections::BTreeSet;

use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use oleaph_coding::{Packed, Since};
use oleaph_objects::ObjectKey;
use oleaph_storage::AppName;

use crate::Destination;
use crate::built::Built;
use crate::name::FileName;
use crate::shape::Shape;

/// How many files are on their way at once.
const AT_ONCE: usize = 8;

/// How the files of a version came to be where they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Files {
    /// How many were sent.
    pub sent: usize,
    /// How many were there already.
    pub there: usize,
    /// How many of the forms that they lie in are what changed since a file of
    /// a version before.
    pub since: usize,
}

impl Files {
    /// These and `others`.
    const fn and(self, others: Self) -> Self {
        Self {
            sent: self.sent.saturating_add(others.sent),
            there: self.there.saturating_add(others.there),
            since: self.since.saturating_add(others.since),
        }
    }

    /// One file, that was `lacking` or not, and lies there in `shapes`.
    fn one(lacking: &BTreeSet<ObjectKey>, shapes: &[&Shape]) -> Self {
        let mut one = Self::default();
        for shape in shapes {
            let count = match shape {
                Shape::Whole(key) if lacking.contains(key) => &mut one.sent,
                Shape::Whole(_) => &mut one.there,
                Shape::Since(..) => &mut one.since,
                Shape::Brotli(_) => continue,
            };
            *count = count.saturating_add(1);
        }
        one
    }
}

/// Puts the files of `built`, the next version of `app`, at `to`: how they came
/// to be there, and all that is there of them, in every form.
pub(crate) async fn put<D: Destination>(
    built: &Built,
    to: &D,
    app: &AppName,
) -> Result<(Files, BTreeSet<ObjectKey>), D::Error> {
    let mut all = (Files::default(), BTreeSet::new());
    if built.is_bare() {
        return Ok(all);
    }
    let shapes = built.shapes(&to.before(app).await?);
    let keys = shapes.values().flatten().map(|shape| shape.key().clone());
    let lacking = to.lacking(keys.collect()).await?;
    let mut putting = stream::iter(&shapes)
        .map(|(name, shapes)| one(built, to, (name, shapes), &lacking))
        .buffer_unordered(AT_ONCE);
    while let Some((there, files)) = putting.try_next().await? {
        all.0 = all.0.and(files);
        all.1.extend(there.iter().map(|shape| shape.key().clone()));
    }
    Ok(all)
}

/// Puts the file `name` at `to`, in those of its `shapes` that are `lacking`
/// there and are worth it: the ones that are there then.
async fn one<'shapes, D: Destination>(
    built: &Built,
    to: &D,
    (name, shapes): (&FileName, &'shapes [Shape]),
    lacking: &BTreeSet<ObjectKey>,
) -> Result<(Vec<&'shapes Shape>, Files), D::Error> {
    let lacks = |shape: &&Shape| lacking.contains(shape.key());
    let (lacks, mut there): (Vec<&Shape>, Vec<&Shape>) = shapes.iter().partition(lacks);
    if !lacks.is_empty() {
        let body = built.file(name)?;
        let whole = body.clone();
        let packed = off(move || Packed::best(&whole)).await;
        for shape in lacks {
            let made = match (shape, &packed) {
                (Shape::Whole(_), _) => Some(body.clone()),
                // What does not shrink is not worth telling by what changed.
                (_, None) => None,
                (Shape::Brotli(_), Some(packed)) => Some(packed.coded().to_vec()),
                (Shape::Since(_, older), Some(packed)) => {
                    let most = packed.coded().len();
                    let made = since(to, older, &body).await?;
                    made.filter(|made| made.len().cmp(&most).is_lt())
                }
            };
            if let Some(made) = made {
                to.keep(shape.key(), made).await?;
                there.push(shape);
            }
        }
    }
    let files = Files::one(lacking, &there);
    Ok((there, files))
}

/// What changed in `body` since the file `older`, if that is at `to` still.
async fn since<D: Destination>(
    to: &D,
    older: &FileName,
    body: &[u8],
) -> Result<Option<Vec<u8>>, D::Error> {
    let there = to.file(older).await?;
    let Some(there) = there.filter(|there| older.names(there)) else {
        return Ok(None);
    };
    let body = body.to_vec();
    let since = off(move || Since::of(&there, &body)).await;
    Ok(since.map(Since::into_coded))
}

/// What `work` makes, off the threads that wait for the network; `None` if it
/// failed, too.
async fn off<T: Send + 'static>(work: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok().flatten()
}
