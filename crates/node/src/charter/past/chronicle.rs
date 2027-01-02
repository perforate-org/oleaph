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
//!                                                   parts
//! <archive>/bft/<line>/part/<hash>                  a part of a state: all
//!                                                   but its keys in chunks,
//!                                                   then its keys, a
//!                                                   subtree at a time
//! <archive>/bft/<line>/epoch/<epoch>                how an epoch began
//! <archive>/bft/<line>/first/vouchers               of a shard a split made:
//!                                                   its space, and who
//!                                                   decided its first epoch
//! <archive>/bft/<line>/first/state                  what the split handed it,
//!                                                   while its first heights
//!                                                   are there
//! ```
//!
//! A line is `<shard>-<domain>`, the domain of the shard's first epoch: a
//! shard that starts again from a moment of another is another line, though
//! it has its id. Numbers in names are 16 hexadecimal digits, so that names
//! sort as they do. Each file is an [`oleaph_codec::Format`], checksum last, but
//! for parts.
//!
//! Each member of a committee may keep its own, and a few may share one:
//! they apply the same heights, and a [`Rewind`] passes over those it
//! played. Whoever reads it believes only the shard's charter: the
//! committee's certificates show the rest ([`oleaph_bft::dag::Replay`]). A
//! shard a split made has no charter: another shard of the space, once
//! shown, tells who decides it ([`Told::is_of`]).

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::time::{Duration, SystemTime};

use oleaph_bft::dag::{
    Certificate, Inventory, Lineage, Picture, Recollection, Replay, Rewind, Stretch, Unfounded,
};
use oleaph_bft::{ChunkHash, Domain, Epoch, Height, Ledger, Parted, Succession, Time, Vouchers};
use oleaph_codec::{DecodeError, Format, Reader};
use oleaph_raft::{Archive, Broken, Last, Trimmed};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_vault::{Excerpt, Proof};

const PAGE: Format = Format::new(*b"OLHP", 1);
const STATE: Format = Format::new(*b"OLHS", 1);
const EPOCH: Format = Format::new(*b"OLHE", 1);
const FIRST: Format = Format::new(*b"OLHF", 1);
const BIRTH: Format = Format::new(*b"OLHB", 1);

/// The files of how a shard a split made began.
const VOUCHERS: (&str, &str) = ("first", "vouchers");
const HANDED: (&str, &str) = ("first", "state");

/// The folder of the lines.
const LINES: &str = "bft";

/// How long a part no state names is kept: the state a node is sending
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

/// Plays what `stretch` has beyond what `replay` did, as `told` watches.
fn watched(replay: &mut Replay, stretch: &Stretch, told: &mut impl Watching) -> Result<(), Untold> {
    let mut words = stretch.words().iter().peekable();
    for passed in stretch.passed() {
        told.signed(replay.hear(&mut words)?);
        if passed.height() > replay.height() {
            replay.pass(passed)?;
            told.ran(passed.height());
        }
    }
    told.signed(replay.hear(&mut words)?);
    Ok(())
}

/// Who is told of heights as they are played again.
pub(crate) trait Watching {
    /// The one at `height` ran.
    fn ran(&mut self, height: Height);

    /// The last that ran came to the state `word` is of, if there is one: its
    /// committee signed it.
    fn signed(&mut self, word: Option<&Certificate>);
}

/// What a record says of a shard that a split made: anyone may have written
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    space: SpaceId,
    vouchers: Vouchers,
}

impl Told {
    /// That a shard of `space` started with `vouchers`.
    #[must_use]
    pub const fn new(space: SpaceId, vouchers: Vouchers) -> Self {
        Self { space, vouchers }
    }

    /// The space.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// Who decided its first epoch.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// Whether the shard `shard`, which `lineage` decided from these vouchers
    /// on, is the one another shard believes `believed` to decide.
    #[must_use]
    pub fn is_of(&self, shard: ShardId, lineage: &Lineage, believed: &Vouchers) -> bool {
        self.vouchers.domain() == Domain::of(shard, self.vouchers.committee())
            && lineage.has(believed)
    }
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

    /// Whether it begins with the shard's first height.
    fn is_first(self) -> bool {
        self.after == Height::ZERO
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

/// What the last files of a chronicle give back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lasting {
    /// When the state was kept that they go on from: none, when they go back
    /// to the shard's beginning.
    pub since: Option<Time>,
    /// The time before which they leave no moment out.
    pub until: Time,
    pub joined: Joined,
}

/// Whether the heights of some pages follow each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Joined {
    /// All of them.
    Whole,
    /// Some between them were never sent: no moment past those comes back.
    Broken,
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

    /// The file `name` of `kind`, which is of `format`, as `body` reads it, if
    /// it is there.
    fn maybe<T>(
        &self,
        (kind, name): (&str, &str),
        format: Format,
        body: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, Broken> {
        let (vault, folder) = (self.archive.vault(), self.folder(kind));
        let place = || vault.place(&folder, name);
        let framed = self.archive.get(&folder, name)?;
        let Some(framed) = framed else {
            return Ok(None);
        };
        let read = format.read(&framed).and_then(|mut reader| {
            let read = body(&mut reader)?;
            reader.finish()?;
            Ok(read)
        });
        read.map(Some).map_err(|error| Broken::Damaged {
            path: place(),
            error: io::Error::new(io::ErrorKind::InvalidData, error),
        })
    }

    /// The file `name` of `kind`, which is there.
    fn file<T>(
        &self,
        (kind, name): (&str, &str),
        format: Format,
        body: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
    ) -> Result<T, Broken> {
        let read = self.maybe((kind, name), format, body)?;
        let missing = || Broken::Missing(self.archive.vault().place(&self.folder(kind), name));
        read.ok_or_else(missing)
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

    /// Adds the state `picture`, but for the parts it shares with `known`,
    /// a state it holds, and says what it is made of: `None` when `picture`
    /// no longer has a part.
    pub(crate) fn keep(
        &self,
        picture: &Picture,
        known: Option<&Inventory>,
    ) -> Result<Option<(Kept, Inventory)>, Broken> {
        let (vault, folder) = (self.archive.vault(), self.folder("part"));
        let known: BTreeSet<_> = known.into_iter().flat_map(Inventory::parts).collect();
        let copied = picture.copy(
            |part| Ok(!known.contains(part) && !vault.holds(&folder, &part.to_string())?),
            |part, bytes| vault.put(&folder, &part.to_string(), bytes),
        )?;
        let Some(inventory) = copied else {
            return Ok(None);
        };
        let kept = Kept {
            time: picture.time(),
            height: picture.state().height(),
        };
        let framed = STATE.write(Vec::new(), |out| inventory.encode(out))?;
        vault.put(&self.folder("state"), &kept.to_string(), &framed)?;
        Ok(Some((kept, inventory)))
    }

    /// Adds how an epoch began.
    pub(crate) fn succeed(&self, succession: &Succession) -> Result<(), Broken> {
        let framed = EPOCH.write(Vec::new(), |out| succession.encode(out))?;
        let name = format!("{:016x}", succession.epoch().get());
        let vault = self.archive.vault();
        Ok(vault.put(&self.folder("epoch"), &name, &framed)?)
    }

    /// Adds how the shard, which a split made, began, as `told`, and `born`,
    /// what the split handed it: unless it holds that, or the shard's first
    /// heights are gone.
    pub(crate) fn begin(&self, told: &Told, born: Option<&Parted>) -> Result<(), Broken> {
        let vault = self.archive.vault();
        let lacks = |(kind, name)| Ok::<_, Broken>(!vault.holds(&self.folder(kind), name)?);
        let put =
            |(kind, name): (&str, &str), framed: &[u8]| vault.put(&self.folder(kind), name, framed);
        if let Some(born) = born
            && lacks(HANDED)?
            && self.pages()?.first().is_none_or(|page| page.is_first())
        {
            put(HANDED, &BIRTH.write(Vec::new(), |out| born.encode(out))?)?;
        }
        if lacks(VOUCHERS)? {
            let framed = FIRST.write(Vec::new(), |out| {
                out.write_all(&told.space.get().to_le_bytes())?;
                told.vouchers.encode(out)
            })?;
            put(VOUCHERS, &framed)?;
        }
        Ok(())
    }

    /// What it says of the shard, when a split made that.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn told(&self) -> Result<Option<Told>, Broken> {
        self.maybe(VOUCHERS, FIRST, |reader| {
            let space = SpaceId::new(reader.read()?);
            Ok(Told::new(space, Vouchers::decode(reader)?))
        })
    }

    /// What the split that made the shard handed it, if the record has it
    /// still.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn born(&self) -> Result<Option<Parted>, Broken> {
        self.maybe(HANDED, BIRTH, |reader| Parted::decode(reader.rest()))
    }

    /// What the state `kept` is made of.
    pub(crate) fn state(&self, kept: Kept) -> Result<Inventory, Broken> {
        self.file(("state", &kept.to_string()), STATE, Inventory::decode)
    }

    /// The moments it gives back, if any.
    pub(crate) fn covered(&self) -> Result<Option<Covered>, Broken> {
        let (pages, states) = (self.pages()?, self.states()?);
        let Some(until) = pages.iter().map(|page| page.shown).max() else {
            return Ok(None);
        };
        let whole = pages.first().is_some_and(|page| page.is_first());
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

    /// Adds the files to `files` that give back the last moment it does, if it
    /// gives any: which ones they give back.
    ///
    /// # Errors
    ///
    /// When the record cannot be read.
    pub(crate) fn last(&self, files: &mut Excerpt) -> Result<Option<Lasting>, Broken> {
        let Some(covered) = self.covered()? else {
            return Ok(None);
        };
        let pages = self.pages()?;
        let mut states = self.states()?.into_iter();
        let kept = states.rfind(|kept| kept.time <= covered.until);
        let first = kept.map_or(Height::ZERO, |kept| kept.height);
        let pages: Vec<_> = pages.into_iter().filter(|page| page.last > first).collect();
        let framed: Proof = |_, framed| Format::is_whole(framed);
        let mut add = |kind, name: String| files.add(&self.folder(kind), name, framed);
        if let Some(kept) = kept {
            add("state", kept.to_string());
        }
        for page in &pages {
            add("page", page.to_string());
        }
        for epoch in self.epochs()? {
            add("epoch", format!("{:016x}", epoch.get()));
        }
        let vault = self.archive.vault();
        for (kind, name) in [VOUCHERS, HANDED] {
            if (kept.is_none() || (kind, name) != HANDED)
                && vault.holds(&self.folder(kind), name)?
            {
                add(kind, name.to_owned());
            }
        }
        if let Some(kept) = kept {
            let folder = self.folder("part");
            for part in self.state(kept)?.parts() {
                files.add(&folder, part.to_string(), is_part);
            }
        }
        let spans = pages.iter().map(|page| (page.after.get(), page.last.get()));
        let last = pages.last().map_or(first, |page| page.last);
        Ok(Some(Lasting {
            since: kept.map(|kept| kept.time),
            until: covered.until,
            joined: if Last::reached(first.get(), spans) >= last.get() {
                Joined::Whole
            } else {
                Joined::Broken
            },
        }))
    }

    /// Who decided each epoch of the shard, whose first `vouchers` decided.
    ///
    /// # Errors
    ///
    /// When the record cannot be read, or an epoch does not follow the one
    /// before.
    pub fn lineage(&self, vouchers: Vouchers) -> Result<Lineage, Untold> {
        let mut lineage = Lineage::new(vouchers);
        for epoch in self.epochs()? {
            let name = format!("{:016x}", epoch.get());
            let succession = self.file(("epoch", &name), EPOCH, Succession::decode)?;
            lineage.learn(&succession).map_err(Unfounded::Forged)?;
        }
        Ok(lineage)
    }

    /// The shard's ledger as it was at `to`: `founding`, which it started
    /// from, with the heights up to then, which `lineage` decided.
    ///
    /// # Errors
    ///
    /// When the record does not show it.
    pub fn rewind(&self, founding: &Ledger, lineage: &Lineage, to: Time) -> Result<Ledger, Untold> {
        let before = |kept: &Kept| kept.time <= to;
        self.played((founding, lineage), before, |replay, pages| {
            self.play(replay, pages, to)
        })
    }

    /// The shard as it was when the second of `at` began, in the heights that
    /// `lineage` decided after `founding`, which it started from: to show others
    /// what it held.
    ///
    /// # Errors
    ///
    /// As [`Chronicle::rewind`].
    pub fn recollect(
        &self,
        founding: &Ledger,
        lineage: &Lineage,
        at: Time,
    ) -> Result<Recollection, Untold> {
        let before = |kept: &Kept| kept.time.second() < at.second();
        self.played((founding, lineage), before, |replay, pages| {
            let from = replay.height();
            let pages = pages.iter().filter(|page| page.last > from);
            let stretches = pages.map(|page| self.page(*page).map_err(Untold::from));
            Recollection::play(replay, at, stretches).map(Some)
        })
    }

    /// Plays all heights of the shard again, from the first state it holds, or
    /// from `founding`, which the shard started from, where the first heights
    /// are there. `told` hears of each, and of each whose state the committee, as
    /// `lineage` has it, signed.
    ///
    /// # Errors
    ///
    /// When the record does not hold them, or a height comes to another state
    /// than was signed.
    pub(crate) fn replay(
        &self,
        founding: Ledger,
        lineage: Lineage,
        told: &mut impl Watching,
    ) -> Result<(), Untold> {
        let pages = self.pages()?;
        let mut replay = Replay::new(founding, lineage);
        if !pages.first().is_some_and(|page| page.is_first()) {
            let first = self.states()?.into_iter().next();
            let kept = first.ok_or(Untold::Late(self.shard))?;
            let inventory = self.state(kept)?;
            replay
                .leap(kept.height, &inventory, |part| self.part(part))
                .map_err(Broken::Io)?;
        }
        for page in pages {
            if page.last > replay.height() {
                watched(&mut replay, &self.page(page)?, told)?;
            }
        }
        Ok(())
    }

    /// What `play` gives with a replay and the pages: one from the last state it
    /// gives anything with, of those that are `before` what it is to reach, or from
    /// `founding`, all of which `lineage` decided.
    fn played<T>(
        &self,
        (founding, lineage): (&Ledger, &Lineage),
        before: impl Fn(&Kept) -> bool,
        play: impl Fn(Replay, &[Span]) -> Result<Option<T>, Untold>,
    ) -> Result<T, Untold> {
        let pages = self.pages()?;
        let mut unfounded = None;
        // The last state may not be shown yet: one before gives the same.
        for kept in self.states()?.into_iter().rev().filter(before) {
            let mut replay = Replay::new(founding.clone(), lineage.clone());
            let inventory = self.state(kept)?;
            replay
                .leap(kept.height, &inventory, |part| self.part(part))
                .map_err(Broken::Io)?;
            match play(replay, &pages) {
                Err(Untold::Unfounded(error)) if !matches!(error, Unfounded::Short(_)) => {
                    let _first = unfounded.get_or_insert(error);
                }
                Err(error) => return Err(error),
                Ok(Some(there)) => return Ok(there),
                Ok(None) => {}
            }
        }
        if pages.first().is_some_and(|page| page.is_first())
            && let Some(there) = play(Replay::new(founding.clone(), lineage.clone()), &pages)?
        {
            return Ok(there);
        }
        Err(unfounded.map_or(Untold::Late(self.shard), Untold::Unfounded))
    }

    /// The heights and certificates in `page`.
    fn page(&self, page: Span) -> Result<Stretch, Broken> {
        self.file(("page", &page.to_string()), PAGE, Stretch::decode)
    }

    /// Plays `replay` on with `pages`, up to `to`, unless it is past that
    /// already.
    fn play(&self, replay: Replay, pages: &[Span], to: Time) -> Result<Option<Ledger>, Untold> {
        let from = replay.height();
        let mut rewind = Rewind::new(replay, to);
        if rewind.is_late() {
            return Ok(None);
        }
        for page in pages.iter().filter(|page| page.last > from) {
            if rewind.is_there() {
                break;
            }
            rewind.play(&self.page(*page)?)?;
        }
        Ok(Some(rewind.finish()?))
    }

    /// The part `part` of a state. Whether it is the one named, the state
    /// it is of shows.
    fn part(&self, part: &ChunkHash) -> io::Result<Vec<u8>> {
        let (vault, folder) = (self.archive.vault(), self.folder("part"));
        let name = part.to_string();
        let held = vault.get(&folder, &name)?;
        held.ok_or_else(|| {
            let missing = Broken::Missing(vault.place(&folder, &name));
            io::Error::new(io::ErrorKind::NotFound, missing)
        })
    }

    /// Removes all of it: the states and the heights first, without which the
    /// rest gives nothing back.
    ///
    /// # Errors
    ///
    /// When it cannot be read or changed. Some is gone then.
    pub fn erase(&self) -> Result<(), Broken> {
        let vault = self.archive.vault();
        for kind in ["state", "page", "part", "epoch", "first"] {
            let folder = self.folder(kind);
            for name in vault.names(&folder)? {
                vault.remove(&folder, &name)?;
            }
        }
        Ok(())
    }

    /// Removes what no moment from `before` on needs, at `now`: the states
    /// before the last one that is not after `before`, the heights up to
    /// that one, then what the shard started from and the parts no state left
    /// names. In that order, what is left gives back what it says when this stops midway.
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
        if !self.pages()?.first().is_some_and(|page| page.is_first()) {
            let (kind, name) = HANDED;
            vault.remove(&self.folder(kind), name)?;
        }
        let mut named = BTreeSet::new();
        for kept in left {
            named.extend(self.state(kept)?.parts().map(|part| part.to_string()));
        }
        let folder = self.folder("part");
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

/// Whether `part` is the part of a state that is called `name`.
fn is_part(name: &str, part: &[u8]) -> bool {
    let name = blake3::Hash::from_hex(name).map(|hash| ChunkHash::new(hash.into()));
    name.is_ok_and(|hash| Inventory::is_named(&hash, part))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::time::{Duration, SystemTime};

    use oleaph_bft::dag::{Passed, Stretch};
    use oleaph_bft::{ChunkHash, Committee, Domain, Height, Parted, Terms, Time, Vouchers};
    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_raft::Archive;
    use oleaph_shard::{Shard, ShardId, ShardState, SpaceId};
    use oleaph_storage::KvState;

    use oleaph_vault::Excerpt;

    use super::{Chronicle, Covered, Joined, Kept, Lasting, STATE, Span, Told};

    /// The heights from `first` to `last`, each of its own number as time.
    fn heights(first: u64, last: u64) -> Stretch {
        let passed = (first..=last).map(|height| {
            let mut bytes = Vec::new();
            for number in [height, height, 0] {
                bytes.extend_from_slice(&number.to_le_bytes());
            }
            // Neither a kept state nor a random value.
            bytes.extend_from_slice(&[0, 0]);
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            Passed::decode(&mut Reader::new(&bytes)).unwrap()
        });
        Stretch::new(passed.collect(), Vec::new())
    }

    fn chronicle(archive: &Archive) -> Chronicle {
        Chronicle::of(archive.clone(), ShardId::new(40), Domain::new([7; 32]))
    }

    /// Keeps a state of one part, `chunk`, at `height`, its time too.
    fn keep(chronicle: &Chronicle, height: u64, chunk: &[u8]) -> io::Result<Kept> {
        let vault = chronicle.archive.vault();
        let hash = ChunkHash::of(chunk);
        vault.put(&chronicle.folder("part"), &hash.to_string(), chunk)?;
        let kept = Kept {
            time: Time::new(height),
            height: Height::new(height),
        };
        let framed = STATE.write(Vec::new(), |out| {
            out.write_all(&1_u32.to_le_bytes())?;
            out.write_all(hash.as_bytes())?;
            // No chunk of its graph.
            out.write_all(&0_u32.to_le_bytes())?;
            // The root of its keys, and no part of them.
            out.write_all(&[1; 32])?;
            out.write_all(&0_u32.to_le_bytes())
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

    /// Puts a page of the heights past `after` to `last` that shows as much.
    fn page(chronicle: &Chronicle, after: u64, last: u64) -> String {
        let span = Span {
            after: Height::new(after),
            last: Height::new(last),
            shown: Time::new(last),
        };
        let folder = chronicle.folder("page");
        let framed = STATE.write(Vec::new(), |_| Ok(())).unwrap();
        let name = span.to_string();
        chronicle
            .archive
            .vault()
            .put(&folder, &name, &framed)
            .unwrap();
        name
    }

    /// The files of `chronicle` that give back its last moment, by kind and
    /// name, and what they give back.
    fn last(chronicle: &Chronicle) -> (Vec<(String, String)>, Option<Lasting>, Excerpt) {
        let mut files = Excerpt::default();
        let last = chronicle.last(&mut files).unwrap();
        let named = files.files().map(|(folder, name, _)| {
            let (_, kind) = folder.rsplit_once('/').unwrap();
            (kind.to_owned(), name.to_owned())
        });
        (named.collect(), last, files)
    }

    #[test]
    fn the_last_moment_needs_a_state_and_the_heights_after_it() {
        let root = tempfile::tempdir().unwrap();
        let chronicle = chronicle(&Archive::new(root.path().to_owned()));
        assert_eq!(last(&chronicle).1, None, "nothing");
        let vault = chronicle.archive.vault();
        for name in ["vouchers", "state"] {
            vault.put(&chronicle.folder("first"), name, b"").unwrap();
        }
        let epoch = format!("{:016x}", 1);
        vault.put(&chronicle.folder("epoch"), &epoch, b"").unwrap();
        let first = page(&chronicle, 0, 4);
        let file = |kind: &str, name: &str| (kind.to_owned(), name.to_owned());
        let (all, begins, _) = last(&chronicle);
        let begun = [
            file("epoch", &epoch),
            file("first", "state"),
            file("first", "vouchers"),
            file("page", &first),
        ];
        assert_eq!(all, begun, "from its beginning on");
        let lasting = |since: Option<u64>, until, joined| Lasting {
            since: since.map(Time::new),
            until: Time::new(until),
            joined,
        };
        assert_eq!(begins, Some(lasting(None, 4, Joined::Whole)));

        let _early = page(&chronicle, 4, 10);
        let kept = [(5, b"a"), (10, b"b"), (13, b"c")]
            .map(|(height, chunk)| keep(&chronicle, height, chunk).unwrap());
        let later = page(&chronicle, 10, 12);
        let (files, whole, excerpt) = last(&chronicle);
        let part = ChunkHash::of(b"b").to_string();
        let since = [
            file("epoch", &epoch),
            file("first", "vouchers"),
            file("page", &later),
            file("part", &part),
            file("state", &kept[1].to_string()),
        ];
        assert_eq!(files, since, "from the last state it shows on");
        assert_eq!(whole, Some(lasting(Some(10), 12, Joined::Whole)));

        let read = |kind, name: &str| excerpt.read(vault, &chronicle.folder(kind), name);
        assert_eq!(read("part", &part).unwrap(), b"b");
        vault.put(&chronicle.folder("part"), &part, b"a").unwrap();
        assert!(read("part", &part).is_err(), "damaged");
        assert!(read("page", &later).is_ok());
        vault.put(&chronicle.folder("page"), &later, b"").unwrap();
        assert!(read("page", &later).is_err(), "damaged");

        vault.remove(&chronicle.folder("page"), &later).unwrap();
        let _gap = page(&chronicle, 11, 12);
        let (_, broken, _) = last(&chronicle);
        assert_eq!(broken, Some(lasting(Some(10), 12, Joined::Broken)));
    }

    //= docs/backup.md#backup-and-restore
    //# It goes back seven days, or as many as `--archive-days <n>` says.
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
        let dated = chronicle.archive.vault().dated(&chronicle.folder("part"));
        let put = |(name, put)| (name == ChunkHash::of(b"a").to_string()).then_some(put);
        let put = dated.unwrap().into_iter().find_map(put).unwrap();
        let day = put.checked_add(Duration::from_secs(86_400)).unwrap();
        assert_eq!(chronicle.trim(Time::new(29), day).unwrap().chunks, 0);
        let later = day.checked_add(Duration::from_secs(1)).unwrap();
        let chunks = chronicle.trim(Time::new(29), later).unwrap();
        assert_eq!((chunks.bases, chunks.chunks), (0, 1), "one nobody names");
        for kept in chronicle.states().unwrap() {
            let inventory = chronicle.state(kept).unwrap();
            let parts: Vec<_> = inventory.parts().collect();
            assert_eq!(parts.len(), 1);
            let _whole = chronicle.part(&parts[0]).unwrap();
        }
    }

    #[test]
    fn a_record_says_how_a_shard_a_split_made_began() {
        let root = tempfile::tempdir().unwrap();
        let chronicle = chronicle(&Archive::new(root.path().to_owned()));
        assert_eq!(chronicle.told().unwrap(), None, "of a charter");
        assert_eq!(chronicle.born().unwrap(), None);
        let key = |seed| NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Enrolment);
        let of_one = |seed| Committee::new(BTreeMap::from([(NodeId::new(1), key(seed))])).unwrap();
        let (one, other) = (of_one(1), of_one(2));
        let of = |committee: &Committee| {
            Vouchers::new(
                oleaph_bft::Epoch::FIRST,
                committee.clone(),
                Domain::of(chronicle.shard(), committee),
            )
        };
        let space = SpaceId::new(7);
        let told = Told::new(space, of(&one));
        assert_eq!((told.space(), told.vouchers()), (space, &of(&one)));
        chronicle.begin(&told, None).unwrap();
        assert_eq!(chronicle.told().unwrap().as_ref(), Some(&told));
        assert_eq!(chronicle.born().unwrap(), None, "one that was adopted");

        let whole = |id| Shard::whole(space, ShardId::new(id));
        let born = |id| {
            let state = ShardState::new(whole(id), KvState::default());
            Parted::new(state.into_medium(), Terms::first())
        };
        let _page = chronicle.write(Height::ZERO, &heights(1, 4)).unwrap();
        chronicle.begin(&told, Some(&born(40))).unwrap();
        chronicle.begin(&told, Some(&born(41))).unwrap();
        assert_eq!(chronicle.born().unwrap(), Some(born(40)), "once");

        // It goes with the first heights, and never comes back.
        let _kept = keep(&chronicle, 4, b"a").unwrap();
        let now = SystemTime::UNIX_EPOCH;
        let _early = chronicle.trim(Time::new(3), now).unwrap();
        assert!(chronicle.born().unwrap().is_some());
        let _next = chronicle.write(Height::new(4), &heights(5, 6)).unwrap();
        let _trimmed = chronicle.trim(Time::new(5), now).unwrap();
        chronicle.begin(&told, Some(&born(40))).unwrap();
        assert_eq!(chronicle.born().unwrap(), None);
        assert_eq!(chronicle.told().unwrap().as_ref(), Some(&told), "for good");

        // Whoever wrote it, only what another shard believes counts.
        let shard = chronicle.shard();
        let is_of = |claimed: &Told, believed: &Vouchers| {
            let lineage = chronicle.lineage(claimed.vouchers().clone()).unwrap();
            claimed.is_of(shard, &lineage, believed)
        };
        assert!(is_of(&told, &of(&one)));
        assert!(!is_of(&told, &of(&other)), "another committee");
        let posing = Vouchers::new(oleaph_bft::Epoch::FIRST, other, of(&one).domain());
        assert!(!is_of(&Told::new(space, posing.clone()), &posing));
    }
}
