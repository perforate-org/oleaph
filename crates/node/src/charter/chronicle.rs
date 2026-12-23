//! The record of a BFT shard in an archive, and playing it again.
//!
//! ```text
//! <archive>/bft/<line>/page/<after>-<last>-<shown>  the heights past `after`
//!                                                   up to `last`, and
//!                                                   certificates, the last
//!                                                   of a height of time
//!                                                   `shown`
//! <archive>/bft/<line>/state/<time>-<height>        a state the shard kept,
//!                                                   by the names of its
//!                                                   chunks
//! <archive>/bft/<line>/chunk/<hash>                 a chunk of a state
//! <archive>/bft/<line>/epoch/<epoch>                how an epoch began
//! ```
//!
//! A line is `<shard>-<domain>`, the domain of the shard's first epoch: a
//! shard that starts again from a moment of another is another line, though
//! it has its id. Numbers in names are 16 hexadecimal digits, so that names
//! sort as they do. Each file is an [`oleaph_codec::Format`], checksum last, but
//! for chunks.
//!
//! Each member of a committee may keep its own, and a few may share one:
//! they apply the same heights, and a [`Rewind`] passes over those it
//! played. Whoever reads it believes only the shard's charter: the
//! committee's certificates show the rest ([`oleaph_bft::dag::Replay`]).

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::time::{Duration, SystemTime};

use oleaph_bft::dag::{Lineage, Picture, Replay, Rewind, Stretch, Unfounded};
use oleaph_bft::{ChunkHash, Domain, Epoch, Height, Ledger, Milestone, Succession, Time, Vouchers};
use oleaph_codec::{DecodeError, Format, Reader};
use oleaph_raft::{Archive, Broken, Trimmed};
use oleaph_shard::ShardId;

const PAGE: Format = Format::new(*b"OLHP", 1);
const STATE: Format = Format::new(*b"OLHS", 1);
const EPOCH: Format = Format::new(*b"OLHE", 1);

/// The folder of the lines.
const LINES: &str = "bft";

/// How long a chunk no state names is kept: the state a node is sending
/// names it once it is whole.
const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a chronicle does not give a moment back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Untold {
    /// It cannot be read.
    #[error(transparent)]
    Archive(#[from] Broken),
    /// What it holds does not give a state the shard's committee signed.
    #[error(transparent)]
    Unfounded(#[from] Unfounded),
    /// It holds no state of before the moment, nor the shard's first
    /// heights.
    #[error("the archive holds nothing of {0} from before that moment")]
    Late(ShardId),
}

/// The record of one BFT shard.
#[derive(Debug, Clone)]
pub struct Chronicle {
    archive: Archive,
    shard: ShardId,
    line: String,
}

/// Which heights a page holds, as its name says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Span {
    after: Height,
    last: Height,
    shown: Time,
}

impl Span {
    /// The last height.
    pub(crate) const fn last(self) -> Height {
        self.last
    }

    /// That of the file `name`.
    fn read(name: &str) -> Option<Self> {
        let mut parts = name.split('-').map(number);
        let span = Self {
            after: Height::new(parts.next()??),
            last: Height::new(parts.next()??),
            shown: Time::new(parts.next()??),
        };
        parts.next().is_none().then_some(span)
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (after, last) = (self.after.get(), self.last.get());
        write!(f, "{after:016x}-{last:016x}-{:016x}", self.shown.get())
    }
}

/// A state the record holds, as its name says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Kept {
    time: Time,
    height: Height,
}

impl Kept {
    /// When the shard kept it, on its clock.
    pub(crate) const fn time(self) -> Time {
        self.time
    }

    /// The height it is of.
    pub(crate) const fn height(self) -> Height {
        self.height
    }

    /// That of the file `name`.
    fn read(name: &str) -> Option<Self> {
        let (time, height) = name.split_once('-')?;
        Some(Self {
            time: Time::new(number(time)?),
            height: Height::new(number(height)?),
        })
    }
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}-{:016x}", self.time.get(), self.height.get())
    }
}

/// The moments a chronicle gives back, on the shard's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Covered {
    /// The first: none, when it goes back to the shard's beginning.
    since: Option<Time>,
    /// The one before which none is left out: that of the last height a
    /// certificate shows.
    until: Time,
}

impl Covered {
    /// The first moment: none, when it goes back to the shard's beginning.
    pub(crate) const fn since(self) -> Option<Time> {
        self.since
    }

    /// The one before which none is left out.
    pub(crate) const fn until(self) -> Time {
        self.until
    }
}

impl Chronicle {
    /// The record in `archive` of the shard `shard` whose first epoch is of
    /// `founded`.
    #[must_use]
    pub fn of(archive: Archive, shard: ShardId, founded: Domain) -> Self {
        let line = format!("{LINES}/{:016x}-{founded}", shard.get());
        Self {
            archive,
            shard,
            line,
        }
    }

    /// The records `archive` holds.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn all(archive: &Archive) -> Result<Vec<Self>, Broken> {
        let names = archive.vault().names(LINES)?;
        let lines = names.iter().filter_map(|name| {
            let (shard, founded) = name.split_once('-')?;
            let founded = Domain::parse(founded).ok()?;
            Some((ShardId::new(number(shard)?), founded))
        });
        Ok(lines
            .map(|(shard, founded)| Self::of(archive.clone(), shard, founded))
            .collect())
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    fn folder(&self, kind: &str) -> String {
        format!("{}/{kind}", self.line)
    }

    /// The names in the folder `kind` that `read` reads, in order.
    fn named<T>(&self, kind: &str, read: impl Fn(&str) -> Option<T>) -> Result<Vec<T>, Broken> {
        let names = self.archive.vault().names(&self.folder(kind))?;
        Ok(names.iter().filter_map(|name| read(name)).collect())
    }

    /// The file `name` of `kind`, which is of `format`, as `body` reads it.
    fn file<T>(
        &self,
        (kind, name): (&str, &str),
        format: Format,
        body: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
    ) -> Result<T, Broken> {
        let (vault, folder) = (self.archive.vault(), self.folder(kind));
        let place = || vault.place(&folder, name);
        let framed = vault.get(&folder, name)?;
        let framed = framed.ok_or_else(|| Broken::Missing(place()))?;
        let read = format.read(&framed).and_then(|mut reader| {
            let read = body(&mut reader)?;
            reader.finish()?;
            Ok(read)
        });
        read.map_err(|error| Broken::Damaged {
            path: place(),
            error,
        })
    }

    /// The pages, in the order of their first heights.
    pub(crate) fn pages(&self) -> Result<Vec<Span>, Broken> {
        self.named("page", Span::read)
    }

    /// The states, in order.
    pub(crate) fn states(&self) -> Result<Vec<Kept>, Broken> {
        self.named("state", Kept::read)
    }

    /// The epochs after the first it knows the beginning of, in order.
    pub(crate) fn epochs(&self) -> Result<Vec<Epoch>, Broken> {
        self.named("epoch", |name| number(name).map(Epoch::new))
    }

    /// Adds the heights of `stretch`, which come after `after`, in one file:
    /// its span and how many bytes it takes, unless there is none.
    pub(crate) fn write(
        &self,
        after: Height,
        stretch: &Stretch,
    ) -> Result<Option<(Span, u64)>, Broken> {
        let Some(last) = stretch.passed().last() else {
            return Ok(None);
        };
        let word = stretch.words().last().map(|word| word.applied().height());
        let shown = stretch
            .passed()
            .iter()
            .rfind(|passed| Some(passed.height()) <= word)
            .map_or(Time::ZERO, oleaph_bft::dag::Passed::time);
        let span = Span {
            after,
            last: last.height(),
            shown,
        };
        let framed = PAGE.write(Vec::new(), |out| stretch.encode(out))?;
        let (vault, folder) = (self.archive.vault(), self.folder("page"));
        vault.put(&folder, &span.to_string(), &framed)?;
        let bytes = u64::try_from(framed.len()).unwrap_or(u64::MAX);
        Ok(Some((span, bytes)))
    }

    /// Adds the state `picture`, whose chunks `chunk` gives, but for those
    /// in `known`, which it holds: whether `chunk` had them all.
    pub(crate) fn keep(
        &self,
        picture: &Picture,
        known: &BTreeSet<ChunkHash>,
        chunk: impl Fn(&ChunkHash) -> Option<Vec<u8>>,
    ) -> Result<Option<Kept>, Broken> {
        let (vault, folder) = (self.archive.vault(), self.folder("chunk"));
        for hash in picture.chunks().iter().filter(|hash| !known.contains(hash)) {
            let name = hash.to_string();
            if vault.holds(&folder, &name)? {
                continue;
            }
            match chunk(hash) {
                Some(bytes) => vault.put(&folder, &name, &bytes)?,
                None => return Ok(None),
            }
        }
        let kept = Kept {
            time: picture.time(),
            height: picture.state().height(),
        };
        let framed = STATE.write(Vec::new(), |out| {
            picture.state().encode(out)?;
            let count = u32::try_from(picture.chunks().len()).map_err(io::Error::other)?;
            out.write_all(&count.to_le_bytes())?;
            let mut hashes = picture.chunks().iter();
            hashes.try_for_each(|hash| out.write_all(hash.as_bytes()))
        })?;
        vault.put(&self.folder("state"), &kept.to_string(), &framed)?;
        Ok(Some(kept))
    }

    /// Adds how an epoch began.
    pub(crate) fn succeed(&self, succession: &Succession) -> Result<(), Broken> {
        let framed = EPOCH.write(Vec::new(), |out| succession.encode(out))?;
        let name = format!("{:016x}", succession.epoch().get());
        let vault = self.archive.vault();
        Ok(vault.put(&self.folder("epoch"), &name, &framed)?)
    }

    /// The state `kept`, by the names of its chunks.
    pub(crate) fn state(&self, kept: Kept) -> Result<(Milestone, Vec<ChunkHash>), Broken> {
        self.file(("state", &kept.to_string()), STATE, |reader| {
            let state = Milestone::decode(reader)?;
            let count: u32 = reader.read()?;
            let hashes = (0..count).map(|_| Ok(ChunkHash::new(reader.read()?)));
            let hashes = hashes.collect::<Result<_, _>>()?;
            Ok((state, hashes))
        })
    }

    /// The moments it gives back, if any.
    pub(crate) fn covered(&self) -> Result<Option<Covered>, Broken> {
        let (pages, states) = (self.pages()?, self.states()?);
        let Some(until) = pages.iter().map(|page| page.shown).max() else {
            return Ok(None);
        };
        let whole = pages.first().is_some_and(|page| page.after == Height::ZERO);
        let first = states.first().map(|kept| kept.time);
        Ok(match (whole, first) {
            (true, _) => Some(Covered { since: None, until }),
            (false, Some(since)) if since <= until => Some(Covered {
                since: Some(since),
                until,
            }),
            (false, _) => None,
        })
    }

    /// The shard's ledger as it was at `to`: `founding`, which its charter
    /// makes, with the heights up to then. `vouchers` decided its first
    /// epoch.
    ///
    /// # Errors
    ///
    /// When the record does not show it.
    pub fn rewind(
        &self,
        founding: &Ledger,
        vouchers: Vouchers,
        to: Time,
    ) -> Result<Ledger, Untold> {
        let mut lineage = Lineage::new(vouchers);
        for epoch in self.epochs()? {
            let name = format!("{:016x}", epoch.get());
            let succession = self.file(("epoch", &name), EPOCH, Succession::decode)?;
            lineage.learn(&succession).map_err(Unfounded::Forged)?;
        }
        let pages = self.pages()?;
        let mut unfounded = None;
        // The last state may not be shown yet: one before gives the same.
        for kept in self.states()?.into_iter().rev() {
            if kept.time > to {
                continue;
            }
            let mut replay = Replay::new(founding.clone(), lineage.clone());
            let (state, hashes) = self.state(kept)?;
            replay
                .leap(state, &self.chunks(&hashes)?)
                .map_err(Broken::Io)?;
            match self.play(replay, &pages, to) {
                Err(Untold::Unfounded(error)) if !matches!(error, Unfounded::Short(_)) => {
                    let _first = unfounded.get_or_insert(error);
                }
                played => return played,
            }
        }
        if pages.first().is_some_and(|page| page.after == Height::ZERO) {
            return self.play(Replay::new(founding.clone(), lineage), &pages, to);
        }
        Err(unfounded.map_or(Untold::Late(self.shard), Untold::Unfounded))
    }

    /// Plays `replay` on with `pages`, up to `to`.
    fn play(&self, replay: Replay, pages: &[Span], to: Time) -> Result<Ledger, Untold> {
        let from = replay.height();
        let mut rewind = Rewind::new(replay, to);
        for page in pages.iter().filter(|page| page.last > from) {
            if rewind.is_there() {
                break;
            }
            let stretch = self.file(("page", &page.to_string()), PAGE, Stretch::decode)?;
            rewind.play(&stretch)?;
        }
        Ok(rewind.finish()?)
    }

    /// The chunks `hashes` name. Whether each is the one named, the state
    /// they make shows.
    fn chunks(&self, hashes: &[ChunkHash]) -> Result<Vec<Vec<u8>>, Broken> {
        let (vault, folder) = (self.archive.vault(), self.folder("chunk"));
        let chunks = hashes.iter().map(|hash| {
            let name = hash.to_string();
            let chunk = vault.get(&folder, &name)?;
            chunk.ok_or_else(|| Broken::Missing(vault.place(&folder, &name)))
        });
        chunks.collect()
    }

    /// Removes what no moment from `before` on needs, at `now`: the states
    /// before the last one that is not after `before`, the heights up to
    /// that one, then the chunks no state left names. In that order, what
    /// is left gives back what it says when this stops midway.
    ///
    /// # Errors
    ///
    /// When it cannot be read or changed.
    pub fn trim(&self, before: Time, now: SystemTime) -> Result<Trimmed, Broken> {
        let mut trimmed = Trimmed::default();
        let vault = self.archive.vault();
        let mut left = self.states()?;
        let Some(serves) = left.iter().rposition(|kept| kept.time <= before) else {
            return Ok(trimmed);
        };
        for old in left.drain(..serves) {
            vault.remove(&self.folder("state"), &old.to_string())?;
            trimmed.bases = trimmed.bases.saturating_add(1);
        }
        let first = left.first().map_or(Height::ZERO, |kept| kept.height);
        for page in self.pages()?.iter().filter(|page| page.last <= first) {
            vault.remove(&self.folder("page"), &page.to_string())?;
            trimmed.pages = trimmed.pages.saturating_add(1);
        }
        let mut named = BTreeSet::new();
        for kept in left {
            named.extend(self.state(kept)?.1.iter().map(ToString::to_string));
        }
        let folder = self.folder("chunk");
        for (name, put) in vault.dated(&folder)? {
            let old = now.duration_since(put).is_ok_and(|age| age > GRACE);
            if old && !named.contains(&name) {
                vault.remove(&folder, &name)?;
                trimmed.chunks = trimmed.chunks.saturating_add(1);
            }
        }
        Ok(trimmed)
    }
}

/// The number that `name` writes in hexadecimal digits.
fn number(name: &str) -> Option<u64> {
    u64::from_str_radix(name, 16).ok()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::{Duration, SystemTime};

    use oleaph_bft::dag::{Passed, Stretch};
    use oleaph_bft::{ChunkHash, Domain, Height, Milestone, StateRoot, Time};
    use oleaph_codec::Reader;
    use oleaph_raft::Archive;
    use oleaph_shard::ShardId;

    use super::{Chronicle, Covered, Kept, STATE, Span};

    /// The heights from `first` to `last`, each of its own number as time.
    fn heights(first: u64, last: u64) -> Stretch {
        let passed = (first..=last).map(|height| {
            let mut bytes = Vec::new();
            for number in [height, height, 0] {
                bytes.extend_from_slice(&number.to_le_bytes());
            }
            bytes.push(0);
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            Passed::decode(&mut Reader::new(&bytes)).unwrap()
        });
        Stretch::new(passed.collect(), Vec::new())
    }

    fn chronicle(archive: &Archive) -> Chronicle {
        Chronicle::of(archive.clone(), ShardId::new(40), Domain::new([7; 32]))
    }

    /// Keeps a state of one chunk, `chunk`, at `height`, its time too.
    fn keep(chronicle: &Chronicle, height: u64, chunk: &[u8]) -> io::Result<Kept> {
        let vault = chronicle.archive.vault();
        let hash = ChunkHash::of(chunk);
        vault.put(&chronicle.folder("chunk"), &hash.to_string(), chunk)?;
        let kept = Kept {
            time: Time::new(height),
            height: Height::new(height),
        };
        let framed = STATE.write(Vec::new(), |out| {
            Milestone::new(kept.height, StateRoot::new([1; 32])).encode(out)?;
            out.write_all(&1_u32.to_le_bytes())?;
            out.write_all(hash.as_bytes())
        })?;
        vault.put(&chronicle.folder("state"), &kept.to_string(), &framed)?;
        Ok(kept)
    }

    #[test]
    fn a_chronicle_lists_what_it_holds() {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().to_owned());
        assert!(Chronicle::all(&archive).unwrap().is_empty(), "none yet");
        let chronicle = chronicle(&archive);
        assert_eq!(chronicle.covered().unwrap(), None, "nothing");
        let none = chronicle.write(Height::new(5), &heights(1, 0)).unwrap();
        assert_eq!(none, None, "no height");
        let (first, bytes) = chronicle
            .write(Height::ZERO, &heights(1, 3))
            .unwrap()
            .unwrap();
        assert_eq!((first.last(), bytes > 0), (Height::new(3), true));
        let (second, _) = chronicle
            .write(Height::new(3), &heights(4, 20))
            .unwrap()
            .unwrap();
        assert_eq!(chronicle.pages().unwrap(), [first, second], "in order");
        assert_eq!(Span::read(&second.to_string()), Some(second));
        assert_eq!(Span::read("1-2"), None, "too short");
        assert_eq!(Span::read("1-2-3-4"), None, "too long");
        assert_eq!(
            chronicle.covered().unwrap(),
            Some(Covered {
                since: None,
                until: Time::ZERO,
            }),
            "no certificate yet"
        );
        let all = Chronicle::all(&archive).unwrap();
        let named: Vec<_> = all.iter().map(|one| (one.shard(), &one.line)).collect();
        assert_eq!(named, [(ShardId::new(40), &chronicle.line)]);
    }

    #[test]
    fn a_chronicle_without_its_first_heights_begins_with_a_state() {
        for (shown, since) in [(9, None), (10, Some(10)), (11, Some(10))] {
            let root = tempfile::tempdir().unwrap();
            let chronicle = chronicle(&Archive::new(root.path().to_owned()));
            let _kept = keep(&chronicle, 10, b"a").unwrap();
            let span = Span {
                after: Height::new(4),
                last: Height::new(12),
                shown: Time::new(shown),
            };
            let (vault, folder) = (chronicle.archive.vault(), chronicle.folder("page"));
            vault.put(&folder, &span.to_string(), b"").unwrap();
            let covered = chronicle.covered().unwrap();
            let first = covered.and_then(Covered::since);
            assert_eq!(first, since.map(Time::new), "shown up to {shown}");
            assert_eq!(covered.is_some(), since.is_some());
        }
    }

    #[test]
    fn a_trim_leaves_what_the_moments_kept_need() {
        let root = tempfile::tempdir().unwrap();
        let chronicle = chronicle(&Archive::new(root.path().to_owned()));
        for (after, last) in [(0, 4), (4, 10), (10, 25), (25, 30)] {
            let heights = heights(after + 1, last);
            let _page = chronicle.write(Height::new(after), &heights).unwrap();
        }
        for (height, chunk) in [(10, b"a"), (20, b"b"), (30, b"c")] {
            let _kept = keep(&chronicle, height, chunk).unwrap();
        }
        let now = SystemTime::UNIX_EPOCH;
        let early = chronicle.trim(Time::new(9), now).unwrap();
        assert_eq!(
            (early.bases, early.pages),
            (0, 0),
            "its first heights serve"
        );

        let trimmed = chronicle.trim(Time::new(29), now).unwrap();
        assert_eq!((trimmed.bases, trimmed.pages, trimmed.chunks), (1, 2, 0));
        let left = chronicle.states().unwrap();
        let left: Vec<u64> = left.iter().map(|kept| kept.height().get()).collect();
        assert_eq!(left, [20, 30], "the last before the moment, and later ones");
        let pages = chronicle.pages().unwrap();
        let pages: Vec<u64> = pages.iter().map(|page| page.last().get()).collect();
        assert_eq!(pages, [25, 30]);
        // Once the files are a day old, whenever this runs.
        let dated = chronicle.archive.vault().dated(&chronicle.folder("chunk"));
        let put = |(name, put)| (name == ChunkHash::of(b"a").to_string()).then_some(put);
        let put = dated.unwrap().into_iter().find_map(put).unwrap();
        let day = put.checked_add(Duration::from_secs(86_400)).unwrap();
        assert_eq!(chronicle.trim(Time::new(29), day).unwrap().chunks, 0);
        let later = day.checked_add(Duration::from_secs(1)).unwrap();
        let chunks = chronicle.trim(Time::new(29), later).unwrap();
        assert_eq!((chunks.bases, chunks.chunks), (0, 1), "one nobody names");
        for kept in chronicle.states().unwrap() {
            let (_, hashes) = chronicle.state(kept).unwrap();
            assert_eq!(chronicle.chunks(&hashes).unwrap().len(), 1, "whole");
        }
    }
}
