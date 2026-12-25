//! Removing what no moment to go back to needs from the copies at a place.
//!
//! It takes an access key that may remove files, which a keeper's need not, so
//! whoever holds the keeper's cannot make the copies go.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::SystemTime;

use oleaph_objects::Moment;

use crate::page::name::{FileName, Kind, PageName, Sheet};
use crate::page::{COPIES, folder_of};
use crate::place::visit::{Mark, SETTLED};
use crate::place::{Place, Shelf, aside};
use crate::trouble::Trouble;

/// What was removed of a copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pruned {
    /// How many files.
    pub files: u64,
    /// How many bytes they had.
    pub bytes: u64,
}

/// A copy being pruned.
#[derive(Debug)]
struct Pruning {
    place: Place,
    folder: String,
    /// Every moment since is one to go back to.
    since: Moment,
    /// What the pages read so far need.
    read: BTreeMap<PageName, Needs>,
}

/// What has to stay while a page does.
#[derive(Debug, Clone)]
struct Needs {
    parent: Option<PageName>,
    bundles: BTreeSet<FileName>,
}

/// Removes from each copy at `place` what no moment from `since` on needs: how
/// it went for each. The last page of a copy stays, however old it is.
///
/// Where there is something to remove, the copy is marked first, and nothing
/// is removed for four hours, for keepers at work to end: they put nothing
/// there until this is over.
///
/// # Errors
///
/// When it cannot be read which copies there are.
pub async fn prune(
    place: Place,
    since: SystemTime,
) -> Result<Vec<(String, Result<Pruned, Trouble>)>, Trouble> {
    let since = Moment::of(since);
    let marking = move || {
        let copies = place.files().vault().names(COPIES)?.into_iter();
        let marked = copies.map(|copy| {
            let folder = folder_of(&copy);
            (copy, Pruning::new(place.clone(), folder, since).mark())
        });
        Ok::<_, Trouble>(marked.collect::<Vec<_>>())
    };
    let marked = aside(marking).await??;
    if marked
        .iter()
        .any(|(_, marked)| matches!(marked, Ok(Some(_))))
    {
        tokio::time::sleep(SETTLED).await;
    }
    let pruning = move || {
        let pruned = marked.into_iter().map(|(copy, marked)| {
            let pruned = marked.and_then(|marked| {
                marked.map_or_else(
                    || Ok(Pruned::default()),
                    |(pruning, mark)| pruning.prune(mark),
                )
            });
            (copy, pruned)
        });
        pruned.collect()
    };
    Ok(aside(pruning).await?)
}

impl Pruning {
    const fn new(place: Place, folder: String, since: Moment) -> Self {
        Self {
            place,
            folder,
            since,
            read: BTreeMap::new(),
        }
    }

    /// Marks the copy, if there is something to remove.
    fn mark(mut self) -> Result<Option<(Self, Mark)>, Trouble> {
        if self.needless()?.is_empty() {
            return Ok(None);
        }
        let mark = Mark::put(self.place.files(), &self.folder)?;
        Ok(Some((self, mark)))
    }

    /// Removes what nothing needs, and takes `mark` off.
    fn prune(mut self, mark: Mark) -> Result<Pruned, Trouble> {
        let removed = self.remove(&mark);
        let left = mark.leave(self.place.files());
        let removed = removed?;
        left?;
        Ok(removed)
    }

    fn remove(&mut self, mark: &Mark) -> Result<Pruned, Trouble> {
        let mut pruned = Pruned::default();
        for sheet in self.needless()? {
            mark.stand()?;
            let folder = sheet.kind().within(&self.folder);
            let vault = self.place.files().vault();
            vault.remove(&folder, &sheet.to_string())?;
            pruned.files = pruned.files.saturating_add(1);
            pruned.bytes = pruned.bytes.saturating_add(sheet.file().len());
        }
        Ok(pruned)
    }

    /// The files that no moment to go back to needs, each after those that
    /// need it.
    fn needless(&mut self) -> Result<Vec<Sheet>, Trouble> {
        let there = Shelf::list(self.place.clone(), self.folder.clone())?;
        let is_since = |page: &&PageName| page.through() > self.since;
        let mut before = there.pages.iter().rev().filter(|page| !is_since(page));
        // The one before shows what the copy held as the first moment came.
        let mut going: Vec<PageName> = before.next().copied().into_iter().collect();
        going.extend(there.pages.iter().filter(is_since));
        let (mut pages, mut bundles) = (BTreeSet::new(), BTreeSet::new());
        while let Some(page) = going.pop() {
            if pages.insert(page) {
                let needs = self.needs(&there, page)?;
                bundles.extend(&needs.bundles);
                going.extend(needs.parent);
            }
        }
        // A page follows one of a moment before.
        let needless = there
            .pages
            .iter()
            .rev()
            .filter(|page| !pages.contains(page));
        let needless = needless.copied().map(Sheet::Page);
        let bundles = there.bundles.difference(&bundles).copied();
        Ok(needless.chain(bundles.map(Sheet::Bundle)).collect())
    }

    /// What the page `name` at `there` needs.
    fn needs(&mut self, there: &Shelf, name: PageName) -> Result<Needs, Trouble> {
        if let Some(needs) = self.read.get(&name) {
            return Ok(needs.clone());
        }
        let page = match there.page(&name) {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
            read => read?,
        };
        let page = page.ok_or_else(|| {
            let folder = Kind::Page.within(&self.folder);
            Trouble::Unread(format!("{folder}/{name}"))
        })?;
        let needs = Needs {
            parent: page.parent,
            bundles: page.placed.iter().map(|(_, at)| at.bundle).collect(),
        };
        let _new = self.read.insert(name, needs.clone());
        Ok(needs)
    }
}
