//! Moving copies from one place to another as they are, and reading all that
//! lies at a place. Neither needs a key that opens the files: what a file is
//! called says whether it is whole.

use std::collections::BTreeSet;
use std::io;
use std::time::Instant;

use crate::name::{Kind, Sheet};
use crate::page::{COPIES, folder_of};
use crate::place::audit::{Finding, Mended};
use crate::place::visit::Visit;
use crate::place::{Files, aside, names};
use crate::trouble::Trouble;

/// How moving a copy to another place went.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Carried {
    /// What the copy is called.
    pub copy: String,
    /// How many files were put, and how many bytes they have.
    pub put: u64,
    /// See [`Self::put`].
    pub bytes: u64,
    /// How many files were there already.
    pub there: u64,
    /// The files that the place they were to come from lost or damaged.
    pub lacking: Vec<String>,
}

/// What reading all that lies at a place found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Checked {
    /// How many files lie there, and how many bytes of them are as they were
    /// put.
    pub files: u64,
    /// See [`Self::files`].
    pub bytes: u64,
    /// Those that are not.
    pub found: Vec<Finding>,
}

impl Checked {
    /// Whether every file is as it was put, now that those were put again that
    /// could be.
    #[must_use]
    pub fn is_mended(&self) -> bool {
        self.found
            .iter()
            .all(|finding| finding.mended != Mended::Not)
    }
}

/// Has the place of `to` have every file that lies at that of `from`, with
/// all moments the copies there go back to: how it went for each copy.
///
/// What was cut short can be done again, and puts what is left. Nothing is
/// removed at either place, and keepers may go on at both.
///
/// # Errors
///
/// When it cannot be read which copies there are, or the copies of the keys
/// for a recovery key cannot be put.
pub async fn carry(
    from: Files,
    to: Files,
) -> Result<Vec<(String, Result<Carried, Trouble>)>, Trouble> {
    let work = move || {
        let keys = oleaph_seal::COPIES;
        for name in from.vault().names(keys)? {
            if !to.vault().holds(keys, &name)?
                && let Some(key) = from.vault().get(keys, &name)?
            {
                to.vault().put(keys, &name, &key)?;
            }
        }
        to.settle()?;
        let copies = from.vault().names(COPIES)?.into_iter();
        let carried = copies.map(|copy| (copy.clone(), copy_over((&from, &to), copy)));
        Ok(carried.collect())
    };
    aside(work).await?
}

/// Reads every file of the copies at the place of `files`, and puts those that
/// are not as they were put again, as one of `donors` has them.
///
/// # Errors
///
/// When the place cannot be read or written, or files are being removed there
/// that some are to be put beside.
pub async fn check(files: Files, donors: Vec<Files>) -> Result<Checked, Trouble> {
    let work = move || {
        let mut checked = Checked {
            files: 0,
            bytes: 0,
            found: Vec::new(),
        };
        for copy in files.vault().names(COPIES)? {
            check_copy(&files, &donors, &folder_of(&copy), &mut checked)?;
        }
        Ok(checked)
    };
    aside(work).await?
}

/// The files that say something of the copy in `folder` of `files`, the
/// bundles first: put in this order, each finds there what it needs.
fn sheets(files: &Files, folder: &str) -> io::Result<BTreeSet<Sheet>> {
    // A bundle is put before the pages that name it.
    let pages = names(files, &Kind::Page.within(folder))?;
    let bundles = names(files, &Kind::Bundle.within(folder))?;
    let bundles = bundles.into_iter().map(Sheet::Bundle);
    Ok(bundles.chain(pages.into_iter().map(Sheet::Page)).collect())
}

/// Where `sheet` of the copy in `folder` lies at a place.
fn path(folder: &str, sheet: &Sheet) -> String {
    format!("{}/{sheet}", sheet.kind().within(folder))
}

/// Puts `bytes`, those of `sheet`, in `folder` of `files`.
fn put(files: &Files, folder: &str, sheet: &Sheet, bytes: &[u8]) -> io::Result<()> {
    files.put(&sheet.kind().within(folder), &sheet.to_string(), bytes)
}

fn len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// Has the second of the places have what the first has of `copy`.
fn copy_over((from, to): (&Files, &Files), copy: String) -> Result<Carried, Trouble> {
    let folder = folder_of(&copy);
    let mut visit = Visit::begin(to, folder.clone())?;
    let there = sheets(to, &folder)?;
    let mut carried = Carried {
        copy,
        put: 0,
        bytes: 0,
        there: 0,
        lacking: Vec::new(),
    };
    for sheet in sheets(from, &folder)? {
        if there.contains(&sheet) {
            carried.there = carried.there.saturating_add(1);
            continue;
        }
        let Some(bytes) = from.whole(&folder, &sheet)? else {
            carried.lacking.push(path(&folder, &sheet));
            continue;
        };
        visit.stand(to, Instant::now())?;
        put(to, &folder, &sheet, &bytes)?;
        carried.put = carried.put.saturating_add(1);
        carried.bytes = carried.bytes.saturating_add(len(&bytes));
    }
    to.settle()?;
    Ok(carried)
}

/// Reads the copy in `folder` of `files`, and mends it from `donors`.
fn check_copy(
    files: &Files,
    donors: &[Files],
    folder: &str,
    checked: &mut Checked,
) -> Result<(), Trouble> {
    let mends = !donors.is_empty();
    let mut visit = mends
        .then(|| Visit::begin(files, folder.to_owned()))
        .transpose()?;
    for sheet in sheets(files, folder)? {
        if let Some(visit) = &mut visit {
            visit.stand(files, Instant::now())?;
        }
        checked.files = checked.files.saturating_add(1);
        if let Some(bytes) = files.whole(folder, &sheet)? {
            checked.bytes = checked.bytes.saturating_add(len(&bytes));
            continue;
        }
        let mut whole = donors
            .iter()
            .filter_map(|donor| donor.whole(folder, &sheet).ok().flatten());
        let mended = match whole.next() {
            Some(bytes) => {
                put(files, folder, &sheet, &bytes)?;
                Mended::Again
            }
            None => Mended::Not,
        };
        checked.found.push(Finding {
            place: files.name().clone(),
            file: path(folder, &sheet),
            mended,
        });
    }
    files.settle()?;
    Ok(())
}
