//! How an index comes to be and goes, while everyone reads and writes on
//! (`specs/indexes`).
//!
//! Each step may be taken again: who makes or drops an index that someone
//! left half made or half dropped goes on with it.

use std::sync::Arc;

use oleaph_gql::{
    By, Carriers, Catalog, Clause, Finds, IndexChange, IndexExtent, IndexId, IndexKey, Key,
    Labeled, Name, Named, Otherwise, Phase, Refused, Undeclared, Unfit, Unindexed, Unsorted,
    Wanted, apart,
};

use crate::catalogs::Error;
use crate::site::Site;
use crate::unanswered::{Broken, Unanswered};

/// The indexes of a space, as they are made and dropped.
#[derive(Debug)]
pub(crate) struct Indexing<L> {
    site: L,
}

/// What an index is to be of: what carries a label, by what, with which
/// properties besides, and only of what something is true of.
type Of<'n> = (&'n Labeled, &'n [Wanted], &'n [Name], Option<&'n Clause>);

impl<L: Site> Indexing<L> {
    /// Those of `site`.
    pub(crate) const fn new(site: L) -> Self {
        Self { site }
    }

    /// Where they are.
    pub(crate) const fn site(&mut self) -> &mut L {
        &mut self.site
    }

    /// Where they were changed.
    pub(crate) fn into_site(self) -> L {
        self.site
    }

    /// Makes `change`, or says why there is nothing to do.
    ///
    /// # Errors
    ///
    /// As [`Self::make`] and [`Self::drop`], unless it is to hold already.
    pub(crate) async fn change(
        &mut self,
        change: &IndexChange,
    ) -> Result<Option<Undeclared>, Unanswered> {
        let (done, otherwise) = match change {
            IndexChange::Make {
                name,
                of,
                by,
                beside,
                only,
                finds,
                otherwise,
            } => {
                let of = (of, by.as_slice(), beside.as_slice(), only.as_ref());
                (apart(|| self.make(name, of, *finds)).await, otherwise)
            }
            IndexChange::Drop {
                name,
                finds,
                otherwise,
            } => (apart(|| self.drop(name, *finds)).await, otherwise),
        };
        match (done, otherwise) {
            (
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Named(name)))),
                Otherwise::Holds,
            ) => Ok(Some(Undeclared::IndexExists(name))),
            (
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Unknown(name)))),
                Otherwise::Holds,
            ) => Ok(Some(Undeclared::NoIndex(name))),
            (done, _) => done.map(|()| None),
        }
    }

    /// Makes an index `name` of what `of` says by `wanted`, with what is `beside`.
    /// It holds all of that once this is done.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. There is no such index when something has a value that
    /// it cannot have, a [`Fault`](oleaph_gql::Fault).
    async fn make(
        &mut self,
        name: &Name,
        (of, wanted, beside, only): Of<'_>,
        finds: Finds,
    ) -> Result<(), Unanswered> {
        // What is computed reads the columns of a table, which have numbers.
        let properties = wanted.iter().filter_map(|one| match &one.key {
            IndexKey::Property(property) => Some(Named::Property(property.clone())),
            IndexKey::Computed(_) => None,
        });
        let others = beside.iter().cloned().map(Named::Property);
        let names = std::iter::once(of.named()).chain(properties);
        let names: Vec<_> = names.chain(others).collect();
        let learnt = self
            .site
            .change(|held: &Catalog| held.learn(&names))
            .await?;
        let by: Option<Vec<_>> = wanted.iter().map(|one| one.sorted(&learnt)).collect();
        let beside = beside.iter().map(|one| learnt.property(one));
        let beside: Option<Vec<_>> = beside.collect();
        let (Some(carriers), Some(by), Some(beside)) = (of.carriers(&learnt), by, beside) else {
            return Err(Unindexed::Unknown(name.clone()).into());
        };
        let refuse = |error: Unsorted| Unfit::Refused(Refused::Unsupported(error.to_string()));
        let by = By::new(by).and_then(|by| by.keeping(beside));
        let extent = IndexExtent::from(by.map_err(refuse)?).only(only.cloned());
        apart(|| self.begin(name, (carriers, extent), finds)).await
    }

    /// Has only one of what `carriers` carry have the same under the properties of
    /// `key`, which an index sees to that is called as it is.
    ///
    /// # Errors
    ///
    /// As [`Self::make`].
    pub(crate) async fn keep(&mut self, carriers: Carriers, key: &Key) -> Result<(), Unanswered> {
        let catalog = self.site.read().await?;
        if catalog.is_unique(carriers, key.by(), key.sharing()) {
            return Ok(());
        }
        let extent = IndexExtent::from(key.by().clone());
        apart(|| self.begin(key.name(), (carriers, extent), key.sharing().into())).await
    }

    /// As [`Self::make`], of `carriers`.
    async fn begin(
        &mut self,
        name: &Name,
        (carriers, extent): (Carriers, IndexExtent),
        finds: Finds,
    ) -> Result<(), Unanswered> {
        let begin = |catalog: &Catalog| {
            let (begun, _) = catalog.index(name, (carriers, extent.clone()), finds)?;
            Ok::<_, Unindexed>(begun)
        };
        let catalog = self.site.change(begin).await?;
        let id = called(&catalog, name, Some(finds))?;
        if catalog.building(id)?.is_none() {
            // It was there without a name.
            return Ok(());
        }
        match apart(|| self.build(id, carriers, &catalog)).await {
            Err(why @ (Unanswered::Broken(Broken::Fault(_)) | Unanswered::Taken(_))) => {
                self.site.end(id).await?;
                Err(why.told(&catalog))
            }
            built => built,
        }
    }

    /// Drops the index `name` and its entries, unless rows are to be found by it
    /// that name others: then it goes by no name any more.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]: with [`Unindexed::Unknown`] when there is none, and
    /// with [`Undeclared::Kept`](oleaph_gql::Undeclared::Kept) when a table
    /// needs it.
    async fn drop(&mut self, name: &Name, finds: Option<Finds>) -> Result<(), Unanswered> {
        let catalog = self.site.read().await?;
        let id = called(&catalog, name, finds)?;
        catalog.is_free(id, name)?;
        let release = |latest: &Catalog| match latest.release(id, name) {
            Err(Unindexed::Missing(_)) => Ok(latest.clone()),
            released => released,
        };
        let released = self.site.change(release).await?;
        if released.building(id).is_ok() {
            // It stays by another name, or for a reference.
            return Ok(());
        }
        self.site.end(id).await?;
        self.serve().await
    }

    /// Has an index find the rows that name others by each reference, where none
    /// does.
    ///
    /// # Errors
    ///
    /// As [`Self::make`].
    pub(crate) async fn serve(&mut self) -> Result<(), Unanswered> {
        loop {
            let latest = self.site.read().await?;
            let unserved = latest.unserved().into_iter().next();
            let Some((rows, reference)) = unserved.map(|(rows, one)| (rows, one.clone())) else {
                return Ok(());
            };
            let serve = |held: &Catalog| Ok::<_, Unindexed>(held.serve(rows, &reference)?.0);
            let catalog = self.site.change(serve).await?;
            let (_, id) = catalog.serve(rows, &reference)?;
            match apart(|| self.build(id, rows.carriers(), &catalog)).await {
                Err(Unanswered::Broken(Broken::Fault(fault))) => {
                    self.site.end(id).await?;
                    return Err(Broken::Fault(fault).into());
                }
                // The reference went meanwhile, and the index with it.
                Err(Unanswered::Catalog(Error::Unindexed(
                    Unindexed::Untimely(_) | Unindexed::Missing(_),
                ))) => {}
                built => built?,
            }
        }
    }

    /// Adds each of `carriers` to index `id`, which `catalog` is the first to
    /// know, and has queries read it.
    async fn build(
        &mut self,
        id: IndexId,
        carriers: Carriers,
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        apart(|| self.site.mark(catalog)).await?;
        // Whoever changes something from here on keeps its entry.
        apart(|| self.site.fill((id, carriers), catalog)).await?;
        let ready = |held: &Catalog| held.advance(id, Phase::Ready);
        let ready = self.site.change(ready).await?;
        apart(|| self.site.mark(&ready)).await?;
        // One that nobody asked for goes where this one does as well.
        for one in ready.spared(carriers) {
            self.site.end(one).await?;
        }
        Ok(())
    }
}

/// The index of `catalog` called `name`.
fn called(catalog: &Catalog, name: &Name, finds: Option<Finds>) -> Result<IndexId, Unindexed> {
    let id = catalog.index_called(name, finds);
    id.ok_or_else(|| Unindexed::Unknown(name.clone()))
}
