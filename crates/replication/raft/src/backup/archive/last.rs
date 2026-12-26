//! What of an archive gives back its last moment: the least to keep for long,
//! when the rest goes.

use std::collections::BTreeMap;

use oleaph_codec::Format;
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use oleaph_vault::Excerpt;

use crate::backup::archive::format::{Manifest, Marks, sections};
use crate::backup::archive::{Archive, CHUNK, LOG, MARKS, Result, Serving, bases, hex, number};

/// The files that an archive needs to give back one moment: an archive too,
/// which gives back that moment and a few before it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Last {
    /// The moment, of a whole millisecond.
    pub at: Deadline,
    /// Where the clock of the shard was whose base is the oldest: what the
    /// shards name since then has to be kept too.
    pub from: Deadline,
    /// The files, without the chunks that lie beside the shards.
    pub files: Excerpt,
}

impl Last {
    /// The last of the entries, or heights, that `spans` have with all from
    /// `from` on, each being those past the first to the second.
    #[must_use]
    pub fn reached(from: u64, spans: impl IntoIterator<Item = (u64, u64)>) -> u64 {
        let mut spans: Vec<_> = spans.into_iter().collect();
        spans.sort_unstable();
        let joined = spans.iter();
        joined.fold(from, |reached, (after, last)| {
            if *after <= reached {
                reached.max(*last)
            } else {
                reached
            }
        })
    }
}

/// The files of `archive` that give back its last moment, as [`Archive::last`]
/// says.
pub(super) fn last(archive: &Archive) -> Result<Option<Last>> {
    let mut files = Excerpt::default();
    let mut marks = Marks::default();
    // They come first: the files they tell of are there by now.
    for name in archive.vault.names(MARKS)? {
        if let Some(framed) = archive.get(MARKS, &name)? {
            let learnt = Marks::decode(&framed);
            marks.learn(learnt.map_err(|error| archive.damaged(MARKS, &name, error))?);
            files.add_as(MARKS, name, framed);
        }
    }
    let Some(until) = marks.until() else {
        return Ok(None);
    };
    let at = Deadline::from_millis(until.millis());
    let serving = archive.serving(at)?;
    let serves = |shard| serving.iter().any(|base| base.shard == shard);
    // One without a base of before may be of a namespace made since, which
    // no other shard's entries give.
    let founding = [ShardId::META, ShardId::FIRST];
    if !marks.shards().chain(founding).all(serves) {
        return Ok(None);
    }
    let Some(from) = serving.iter().map(|base| base.clock).min() else {
        return Ok(None);
    };
    let pages: Vec<_> = archive.pages(from)?.collect();
    if !leads(archive, &serving, &pages, &marks)? {
        return Ok(None);
    }
    for Serving { shard, name, .. } in serving {
        let folder = bases(shard);
        let base = archive.read(&folder, &name, Manifest::decode)?;
        for digest in base.chunks() {
            files.add(CHUNK, hex(digest), is_named);
        }
        files.add(&folder, name, |_, framed| Format::is_whole(framed));
    }
    for page in pages {
        files.add(LOG, page, |_, framed| Format::is_whole(framed));
    }
    Ok(Some(Last { at, from, files }))
}

/// Whether `pages` have every entry from each of the bases `serving` on up
/// to where `marks` say the archive holds its shard.
fn leads(archive: &Archive, serving: &[Serving], pages: &[String], marks: &Marks) -> Result<bool> {
    let mut spans = BTreeMap::<ShardId, Vec<(u64, u64)>>::new();
    for page in pages {
        for section in archive.read(LOG, page, sections)? {
            let span = (section.before().get(), section.last().get());
            spans.entry(section.shard()).or_default().push(span);
        }
    }
    Ok(serving.iter().all(|base| {
        let index = base.name.split_once('-');
        let index = index.and_then(|(_, index)| number(index));
        let spans = spans.remove(&base.shard).unwrap_or_default();
        let reached = Last::reached(index.unwrap_or(0), spans);
        reached >= marks.of(base.shard).last().get()
    }))
}

/// Whether `chunk` is that of the hash `name`.
fn is_named(name: &str, chunk: &[u8]) -> bool {
    hex(blake3::hash(chunk).as_bytes()) == name
}
