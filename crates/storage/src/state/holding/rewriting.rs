//! Writing the values of an app in the format that it writes now, some for
//! each command that says so ([`Install::Rewriting`](crate::Install::Rewriting)).
//!
//! What a change does once comes first, on the shard that holds the app's
//! first key: the key before that says which changes did theirs
//! ([`group::setup_of`]). Then the shard looks at the values that it did not
//! look at yet, in key order, and gives the app those that are in another
//! format. The app writes them again as its own code does it, so a value that
//! it cannot read stops this, and nothing else.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_data::{Format, Formats, unmarked};

use super::reading;
use super::setup::Mark;
use crate::command::app::AppName;
use crate::command::call::Call;
use crate::command::kept::Procedures;
use crate::command::kept::rewriting::{Snag, Stopped};
use crate::command::txn::{KeyRange, ReadSet, WriteBatch};
use crate::group;
use crate::outcome::Abort;
use crate::span::{End, Span, Spans};
use crate::state::locks::Locks;
use crate::state::{Medium, View};

/// The most keys that one command looks at.
const LOOKED: usize = 4096;

/// The bytes of values that it gives the app, once there are as many: one more
/// value than fits is given all the same.
const GIVEN: usize = 1 << 20;

/// The data of an app that is to be in the format that it writes now, and some
/// of its keys that were looked at, as the apps know them.
pub(super) struct Look<'app> {
    app: &'app AppName,
    formats: Formats,
    writing: Format,
    /// All of those keys.
    span: Span,
    /// Those whose values are in another format, with what they hold.
    others: Vec<(Vec<u8>, Vec<u8>)>,
}

impl<'app> Look<'app> {
    /// That at the first of `span`, whose values are `entries`, of the data of
    /// `app` with these formats: as far as holds `pace` values in another format
    /// than `writing`.
    fn over<'entry, E>(
        (app, formats, writing): (&'app AppName, Formats, Format),
        (span, pace): (Span, usize),
        entries: impl Iterator<Item = Result<(Vec<u8>, Cow<'entry, [u8]>), E>>,
    ) -> Result<Self, E> {
        let mut look = Self {
            app,
            formats,
            writing,
            span,
            others: Vec::new(),
        };
        let mut bytes = 0_usize;
        for (seen, entry) in (1..).zip(entries) {
            let (key, value) = entry?;
            if look.is_other(&key, &value) {
                bytes = bytes.saturating_add(value.len());
                look.others.push((key.clone(), value.into_owned()));
            }
            if seen >= LOOKED || look.others.len() >= pace || bytes >= GIVEN {
                let end = End::Before([key.as_slice(), &[0]].concat());
                look.span = Span::new(look.span.start(), end).unwrap_or(look.span);
                break;
            }
        }
        Ok(look)
    }

    /// Whether the `value` of `key` is not in the format in which the app keeps
    /// it as it writes the one of now.
    fn is_other(&self, key: &[u8], value: &[u8]) -> bool {
        let wanted = self
            .app
            .within(key)
            .and_then(|key| self.formats.of_value(key, self.writing));
        // One whose format cannot be told is the app's to complain of.
        wanted.is_some_and(|wanted| unmarked(value).map_or(true, |(format, _)| format != wanted))
    }

    /// The first of those whose values are in another format, or the first that
    /// was looked at.
    fn first(&self) -> Vec<u8> {
        let first = self.others.first().map(|(key, _)| key.clone());
        first.unwrap_or_else(|| self.span.start().to_vec())
    }

    /// Those whose values are in another format, by the keys that the app knows,
    /// with what they hold.
    fn others(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let others = self.others.iter();
        let within = others.filter_map(|(key, value)| Some((self.app.within(key)?, value)));
        within
            .map(|(key, value)| (key.to_vec(), value.clone()))
            .collect()
    }

    /// How many values the app is given.
    fn given(&self) -> u32 {
        u32::try_from(self.others.len()).unwrap_or(u32::MAX)
    }

    /// Notes in `procedures` that nothing is left of it, for `burned` fuel.
    fn done(&self, procedures: &mut Procedures, burned: u64) {
        procedures.looked(self.app, &self.span, burned);
    }

    /// What a transaction would read that looked at the same on the shard of
    /// `procedures`.
    fn reads(&self, procedures: &Procedures) -> ReadSet {
        let mut reads = ReadSet::default();
        if let Some(span) = procedures.placed(&self.span) {
            let range = KeyRange::new(Bound::Included(span.start()), span.end().bound());
            reads.add_range(range);
        }
        reads
    }

    /// The same of the keys before `key` alone, if there are any.
    fn before(mut self, key: &[u8]) -> Option<Self> {
        self.span = Span::new(self.span.start(), End::Before(key.to_vec()))?;
        self.others.retain(|(other, _)| other.as_slice() < key);
        Some(self)
    }
}

/// What an app has to do next for its data to be in the format that it writes
/// now.
pub(super) enum Turn<'app> {
    /// What the change to this format does once.
    Change(&'app AppName, Format),
    /// Writing the values again that a look found.
    Values(Look<'app>),
}

impl<'app> Turn<'app> {
    /// That of `app`, on a shard of the keys `held` or of every key, whose values
    /// are `latest`. There is none if no value is left, or if the app stopped at
    /// one.
    pub(super) fn next<M: Medium>(
        (latest, locks): (&View<'_, M>, &Locks),
        procedures: &Procedures,
        app: &'app AppName,
        held: Option<&Spans>,
    ) -> Result<Result<Option<Self>, Abort>, M::Error> {
        let kept = procedures.rewriting(app);
        let goes_on = kept.is_some_and(|kept| kept.stopped().is_none());
        let Some(release) = procedures.running(app).filter(|_| goes_on) else {
            return Ok(Ok(None));
        };
        let formats = match reading::formats_of(procedures, release.digest()) {
            Ok(formats) => formats,
            Err(abort) => return Ok(Err(abort)),
        };
        let writing = release.writing();
        // All of an area is on the shard that has it.
        let held = held.filter(|_| !procedures.are_of_area());
        let mark = procedures.place(group::setup_of(app.as_str()));
        let begins = held.is_none_or(|held| held.contains(&mark));
        let mark = begins.then_some(mark);
        if let Some(change) = change_due(latest, mark.as_deref(), (&formats, writing))? {
            return Ok(Ok(Some(Self::Change(app, change))));
        }
        let looked = look((latest, locks), procedures, (app, formats, writing))?;
        Ok(looked.map(Self::Values).map(Some))
    }

    /// The call that has the app, one of `procedures`, do it, unless there is
    /// nothing to do.
    pub(super) fn call(&self, procedures: &Procedures) -> Option<Call> {
        let call = match self {
            Self::Change(app, change) => Some(Call::change((*app).clone(), *change)),
            Self::Values(look) => {
                let others = look.others();
                (!others.is_empty()).then(|| Call::rewriting(look.app.clone(), others))
            }
        };
        call.map(|call| procedures.own(call))
    }

    /// Why the app, one of `procedures`, stops, if it left one of the values
    /// that it was given, now `latest`, in another format.
    pub(super) fn missed<M: Medium>(
        &self,
        latest: &View<'_, M>,
        procedures: &Procedures,
    ) -> Result<Option<Stopped>, M::Error> {
        let Self::Values(look) = self else {
            return Ok(None);
        };
        for (key, _) in &look.others {
            let value = latest.get(&procedures.place(key.clone()))?;
            if value.is_some_and(|value| look.is_other(key, &value)) {
                let says = format!("the app left it in another format than {}", look.writing);
                let at = Snag::Value(key.clone());
                return Ok(Some(Stopped::new(at, says.into_bytes())));
            }
        }
        Ok(None)
    }

    /// Notes in `procedures` that it is done, for `burned` fuel.
    pub(super) fn done(&self, procedures: &mut Procedures, burned: u64) {
        if let Self::Values(look) = self {
            look.done(procedures, burned);
        }
    }

    /// Notes in `procedures` that the app failed to do it, for `reason`.
    pub(super) fn failed(&self, procedures: &mut Procedures, reason: Vec<u8>) {
        let (app, given, at) = match self {
            Self::Change(app, change) => (*app, 1, Snag::Change(*change)),
            Self::Values(look) => (look.app, look.given(), Snag::Value(look.first())),
        };
        procedures.faltered(app, given, Stopped::new(at, reason));
    }
}

/// The first change that did not do yet what it does once, as the key `mark`
/// says, if this shard is the one that has it, where it does.
fn change_due<M: Medium>(
    latest: &View<'_, M>,
    mark: Option<&[u8]>,
    (formats, writing): (&Formats, Format),
) -> Result<Option<Format>, M::Error> {
    let Some(mark) = mark else {
        return Ok(None);
    };
    let ran = latest.get(mark)?;
    let ran = ran
        .as_deref()
        .and_then(Mark::read)
        .map_or(Format::FIRST, Mark::ran);
    Ok(formats.once_after(ran, writing).next())
}

/// Looks at the first of the values of `app` in `latest` that are left, up to the first
/// key that a transaction holds, or says why there is none before that.
fn look<'app, M: Medium>(
    (latest, locks): (&View<'_, M>, &Locks),
    procedures: &Procedures,
    (app, formats, writing): (&'app AppName, Formats, Format),
) -> Result<Result<Look<'app>, Abort>, M::Error> {
    let Some((span, pace)) = procedures.rewriting(app).and_then(|kept| {
        let pace = usize::try_from(kept.pace()).unwrap_or(usize::MAX);
        Some((kept.left().iter().next()?, pace))
    }) else {
        return Ok(Err(Abort::Uninstalled));
    };
    let Some(placed) = procedures.placed(&span) else {
        return Ok(Err(Abort::Uninstalled));
    };
    let entries = latest.range(Bound::Included(placed.start()), placed.end().bound());
    let entries = entries.filter_map(|entry| {
        let known = entry.map(|(key, value)| Some((procedures.known(&key)?.to_vec(), value)));
        known.transpose()
    });
    let mut look = Look::over((app, formats, writing), (span.clone(), pace), entries)?;
    loop {
        // What a transaction is about to write may be of before.
        let Some(abort) = locks.conflict(&look.reads(procedures), &WriteBatch::new()) else {
            return Ok(Ok(look));
        };
        let Abort::Locked { key, .. } = &abort else {
            return Ok(Err(abort));
        };
        match procedures.known(key).and_then(|key| look.before(key)) {
            Some(shorter) => look = shorter,
            None => return Ok(Err(abort)),
        }
    }
}
