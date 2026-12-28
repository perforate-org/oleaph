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

use super::setup::{self, Mark};
use crate::command::call::Call;
use crate::command::install::AppName;
use crate::command::kept::Procedures;
use crate::command::kept::rewriting::{Snag, Stopped};
use crate::command::script::graphing::Graphing;
use crate::command::txn::{KeyRange, ReadSet, WriteBatch};
use crate::group;
use crate::outcome::{Abort, Outcome};
use crate::span::{End, Span, Spans};
use crate::state::{KvStateOn, Medium, Noted};
use crate::version::Version;

/// The most keys that one command looks at.
const LOOKED: usize = 4096;

/// The bytes of values that it gives the app, once there are as many: one more
/// value than fits is given all the same.
const GIVEN: usize = 1 << 20;

/// The data of an app that is to be in the format that it writes now, and some
/// of its keys that were looked at.
struct Look<'data> {
    app: &'data AppName,
    formats: &'data Formats,
    writing: Format,
    /// All of those keys.
    span: Span,
    /// Those whose values are in another format, with what they hold.
    others: Vec<(Vec<u8>, Vec<u8>)>,
}

impl<'data> Look<'data> {
    /// That at the first of `span`, whose values are `entries`, of the data of
    /// `app` with these formats: as far as holds `pace` values in another format
    /// than `writing`.
    fn over<'entry, E>(
        (app, formats, writing): (&'data AppName, &'data Formats, Format),
        (span, pace): (Span, usize),
        entries: impl Iterator<Item = Result<(Cow<'entry, [u8]>, Cow<'entry, [u8]>), E>>,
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
                look.others.push((key.to_vec(), value.into_owned()));
            }
            if seen >= LOOKED || look.others.len() >= pace || bytes >= GIVEN {
                let end = End::Before([&*key, &[0]].concat());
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

    /// The first of those whose values are in another format.
    fn first(&self) -> Option<Vec<u8>> {
        self.others.first().map(|(key, _)| key.clone())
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

    /// What a transaction would read that looked at the same.
    fn reads(&self) -> ReadSet {
        let mut reads = ReadSet::default();
        let past = self.span.end().bound();
        reads.add_range(KeyRange::new(Bound::Included(self.span.start()), past));
        reads
    }

    /// Notes in `procedures` that nothing is left of it, for `burned` fuel.
    fn done(&self, procedures: &mut Procedures, burned: u64) {
        procedures.looked(self.app, &self.span, burned);
    }

    /// The same of the keys before `key` alone, if there are any.
    fn before(mut self, key: &[u8]) -> Option<Self> {
        self.span = Span::new(self.span.start(), End::Before(key.to_vec()))?;
        self.others.retain(|(other, _)| other.as_slice() < key);
        Some(self)
    }
}

/// The app that a command has rewrite values, and the version of the command.
type At<'app> = (&'app AppName, Version);

impl<M: Medium> KvStateOn<M> {
    /// Has `app` rewrite some of the values that may be in a format of
    /// before, if any are left and it did not stop at one.
    pub(super) fn rewrite(
        &mut self,
        (app, version): At<'_>,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let kept = self.procedures.rewriting(app);
        let goes_on = kept.is_some_and(|kept| kept.stopped().is_none());
        let release = self.procedures.running(app).filter(|_| goes_on);
        let Some(release) = release else {
            return self.write(version, WriteBatch::new(), noted);
        };
        let formats = match self.formats_of(release.digest()) {
            Ok(formats) => formats,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let data = (&formats, release.writing());
        match self.change_due(app, data, graph.keys())? {
            Some(change) => self.change((app, version), change, graph, noted),
            None => self.values((app, version), data, graph, noted),
        }
    }

    /// Has the app do what `change` does once.
    fn change(
        &mut self,
        (app, version): At<'_>,
        change: Format,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let call = Call::change(app.clone(), change);
        let (failed, _burned) = self.have(&call, version, graph, noted)?;
        self.went_on((app, version), failed, (1, Snag::Change(change)), noted)
    }

    /// Has the app write some values again whose data is as `data` says: its
    /// formats, and the one that it writes.
    fn values(
        &mut self,
        (app, version): At<'_>,
        data: (&Formats, Format),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let looked = match self.look(app, data)? {
            Ok(looked) => looked,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let Some(first) = looked.first() else {
            looked.done(&mut self.procedures, 0);
            return self.write(version, WriteBatch::new(), noted);
        };
        let entries = looked.others();
        let given = u32::try_from(entries.len()).unwrap_or(u32::MAX);
        let call = Call::rewriting(app.clone(), entries);
        let (failed, burned) = self.have(&call, version, graph, noted)?;
        if failed.is_none() {
            if let Some(key) = self.missed(&call, &looked)? {
                let says = format!("the app left it in another format than {}", data.1);
                let stopped = Stopped::new(Snag::Value(key), says.into_bytes());
                self.procedures.faltered(app, 1, stopped);
            } else {
                looked.done(&mut self.procedures, burned);
            }
        }
        self.went_on((app, version), failed, (given, Snag::Value(first)), noted)
    }

    /// The first of the keys that `call` was to rewrite, by what it `looked` at,
    /// whose value is still in another format.
    fn missed(&self, call: &Call, looked: &Look<'_>) -> Result<Option<Vec<u8>>, M::Error> {
        for key in call.rewrites() {
            let value = self.latest().get(&key)?;
            if value.is_some_and(|value| looked.is_other(&key, &value)) {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    /// The first change that did not do yet what it does once, if this shard,
    /// of the keys `held`, is the one where it does.
    fn change_due(
        &self,
        app: &AppName,
        (formats, writing): (&Formats, Format),
        held: Option<&Spans>,
    ) -> Result<Option<Format>, M::Error> {
        let mark = group::setup_of(app.as_str());
        if held.is_some_and(|held| !held.contains(&mark)) {
            return Ok(None);
        }
        let ran = self.latest().get(&mark)?;
        let ran = ran
            .as_deref()
            .and_then(Mark::read)
            .map_or(Format::FIRST, Mark::ran);
        Ok(formats.once_after(ran, writing).next())
    }

    /// Looks at the first of the values of `app` that are left, up to the first
    /// key that a transaction holds, or says why there is none before that.
    fn look<'data>(
        &self,
        app: &'data AppName,
        (formats, writing): (&'data Formats, Format),
    ) -> Result<Result<Look<'data>, Abort>, M::Error> {
        let Some((span, pace)) = self.procedures.rewriting(app).and_then(|kept| {
            let pace = usize::try_from(kept.pace()).unwrap_or(usize::MAX);
            Some((kept.left().iter().next()?, pace))
        }) else {
            return Ok(Err(Abort::Uninstalled));
        };
        let past = span.end().clone();
        let entries = self
            .latest()
            .range(Bound::Included(span.start()), past.bound());
        let mut look = Look::over((app, formats, writing), (span.clone(), pace), entries)?;
        loop {
            // What a transaction is about to write may be of before.
            let Some(abort) = self.locks.conflict(&look.reads(), &WriteBatch::new()) else {
                return Ok(Ok(look));
            };
            let Abort::Locked { key, .. } = &abort else {
                return Ok(Err(abort));
            };
            match look.before(key) {
                Some(shorter) => look = shorter,
                None => return Ok(Err(abort)),
            }
        }
    }

    /// Has an app do what `call` says at `version`: why it did not, if it did
    /// not, and the fuel that it burned.
    fn have(
        &mut self,
        call: &Call,
        version: Version,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(Option<Abort>, u64), M::Error> {
        let call = graph
            .keys()
            .map_or_else(|| call.clone(), |held| self.opened(call, held).into_owned());
        let mut burned = 0;
        let ended = self.call(version, (&call, None), graph, &mut |note| {
            if let Noted::Burned(fuel) = note {
                burned = fuel;
            }
            noted(note);
        })?;
        let failed = setup::failed(ended);
        if failed.is_none() && self.version < version {
            // It wrote nothing, and what the shard knows of it changes.
            let _committed: Outcome = self.write(version, WriteBatch::new(), noted)?;
        }
        Ok((failed, burned))
    }

    /// What the command came to: the app did what it was to do with the `given`
    /// values, or `failed`, `at` one, for a reason that is noted unless it may
    /// pass.
    fn went_on(
        &mut self,
        (app, version): At<'_>,
        failed: Option<Abort>,
        (given, at): (u32, Snag),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        match failed {
            None => Ok(Outcome::Committed(version)),
            Some(Abort::Unstarted(reason)) => {
                let stopped = Stopped::new(at, reason);
                self.procedures.faltered(app, given, stopped);
                self.write(version, WriteBatch::new(), noted)
            }
            Some(abort) => Ok(Outcome::Aborted(abort)),
        }
    }
}
