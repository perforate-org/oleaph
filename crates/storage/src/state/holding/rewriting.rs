//! Writing the values of an app in the format that it writes now, some for
//! each command that says so ([`Install::Rewriting`](crate::Install::Rewriting)).
//!
//! What a change does once comes first, on the shard that holds the app's
//! first key: the key before that says which changes did theirs
//! ([`group::setup_of`]). Then the shard looks at the values that it did not
//! look at yet, in key order, and gives the app those that are in another
//! format. The app writes them again as its own code does it, so a value that
//! it cannot read stops this, and nothing else.

use std::ops::Bound;

use oleaph_data::{Format, Formats, unmarked};

use super::setup;
use crate::command::call::{Body, Call, Language, Uncatalogued, formats};
use crate::command::install::{AppName, Release};
use crate::command::kept::modules;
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

/// Some keys that were looked at.
struct Look {
    /// All of them.
    span: Span,
    /// Those whose values are in another format, with what they hold.
    others: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Look {
    /// The same of the keys before `key` alone, if there are any.
    fn before(mut self, key: &[u8]) -> Option<Self> {
        self.span = Span::new(self.span.start(), End::Before(key.to_vec()))?;
        self.others.retain(|(other, _)| other.as_slice() < key);
        Some(self)
    }
}

/// The rewriting of the values of one app by one command.
pub(super) struct Rewriter<'state, M> {
    state: &'state mut KvStateOn<M>,
    app: &'state AppName,
    version: Version,
}

impl<'state, M: Medium> Rewriter<'state, M> {
    /// That of `app` in `state`, at `version`.
    pub(super) const fn new(
        state: &'state mut KvStateOn<M>,
        app: &'state AppName,
        version: Version,
    ) -> Self {
        Self {
            state,
            app,
            version,
        }
    }

    /// Has the app rewrite some of the values that may be in a format of
    /// before, if any are left and it did not stop at one.
    pub(super) fn step(
        mut self,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let kept = self.state.procedures.rewriting(self.app);
        let goes_on = kept.is_some_and(|kept| kept.stopped().is_none());
        let release = self.state.procedures.running(self.app).filter(|_| goes_on);
        let Some(release) = release else {
            return self.state.write(self.version, WriteBatch::new(), noted);
        };
        let formats = match self.formats_of(release) {
            Ok(formats) => formats,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let data = (&formats, release.writing());
        match self.change_due(data, graph.keys())? {
            Some(change) => self.change(change, graph, noted),
            None => self.values(data, graph, noted),
        }
    }

    /// Has the app do what `change` does once.
    fn change(
        &mut self,
        change: Format,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let call = Call::change(self.app.clone(), change);
        let (failed, _burned) = self.have(&call, graph, noted)?;
        self.went_on(failed, (1, Snag::Change(change)), noted)
    }

    /// Has the app write some values again whose data is as `data` says: its
    /// formats, and the one that it writes.
    fn values(
        &mut self,
        data: (&Formats, Format),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let looked = match self.look(data)? {
            Ok(looked) => looked,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let Some((first, _)) = looked.others.first().cloned() else {
            self.state.procedures.looked(self.app, &looked.span, 0);
            return self.state.write(self.version, WriteBatch::new(), noted);
        };
        let given = u32::try_from(looked.others.len()).unwrap_or(u32::MAX);
        let area = self.app.area().len();
        let within = |key: Vec<u8>| key.get(area..).unwrap_or_default().to_vec();
        let entries = looked.others.into_iter();
        let entries = entries.map(|(key, value)| (within(key), value)).collect();
        let call = Call::rewriting(self.app.clone(), entries);
        let (failed, burned) = self.have(&call, graph, noted)?;
        if failed.is_none() {
            if let Some(key) = self.missed(&call, data)? {
                let says = format!("the app left it in another format than {}", data.1);
                let stopped = Stopped::new(Snag::Value(key), says.into_bytes());
                self.state.procedures.faltered(self.app, 1, stopped);
            } else {
                let procedures = &mut self.state.procedures;
                procedures.looked(self.app, &looked.span, burned);
            }
        }
        self.went_on(failed, (given, Snag::Value(first)), noted)
    }

    /// The first key that `call` was to rewrite whose value is still in another
    /// format.
    fn missed(&self, call: &Call, data: (&Formats, Format)) -> Result<Option<Vec<u8>>, M::Error> {
        for key in call.rewrites() {
            let value = self.state.latest().get(&key)?;
            if value.is_some_and(|value| is_other(self.app, &key, &value, data)) {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    /// The formats of the data of the app that `release` is.
    fn formats_of(&self, release: Release) -> Result<Formats, Abort> {
        let digest = release.digest();
        let bytes = modules::body(digest).ok_or(Abort::Unscripted)?;
        let body = Body::new(digest, &bytes, self.state.procedures.allowance());
        formats(Language::Wasm, body).map_err(|unread| match unread {
            Uncatalogued::Uninterpreted => Abort::Uninterpreted,
            Uncatalogued::Unread(says) => Abort::Unstarted(says.into_bytes()),
        })
    }

    /// The first change that did not do yet what it does once, if this shard,
    /// of the keys `held`, is the one where it does.
    fn change_due(
        &self,
        (formats, writing): (&Formats, Format),
        held: Option<&Spans>,
    ) -> Result<Option<Format>, M::Error> {
        let mark = group::setup_of(self.app.as_str());
        if held.is_some_and(|held| !held.contains(&mark)) {
            return Ok(None);
        }
        let ran = self.state.latest().get(&mark)?;
        let ran = ran.as_deref().and_then(setup::ran).unwrap_or(Format::FIRST);
        Ok(formats.once_after(ran, writing).next())
    }

    /// Looks at the first of the values of `app` that are left, up to the first
    /// key that a transaction holds, or says why there is none before that.
    fn look(
        &self,
        (formats, writing): (&Formats, Format),
    ) -> Result<Result<Look, Abort>, M::Error> {
        let Some((span, pace)) = self.state.procedures.rewriting(self.app).and_then(|kept| {
            let pace = usize::try_from(kept.pace()).unwrap_or(usize::MAX);
            Some((kept.left().iter().next()?, pace))
        }) else {
            return Ok(Err(Abort::Uninstalled));
        };
        let (mut others, mut bytes, mut last) = (Vec::new(), 0_usize, None);
        let entries = self
            .state
            .latest()
            .range(Bound::Included(span.start()), span.end().bound());
        for (seen, entry) in (1..).zip(entries) {
            let (key, value) = entry?;
            if is_other(self.app, &key, &value, (formats, writing)) {
                bytes = bytes.saturating_add(value.len());
                others.push((key.to_vec(), value.into_owned()));
            }
            if seen >= LOOKED || others.len() >= pace || bytes >= GIVEN {
                last = Some([&*key, &[0]].concat());
                break;
            }
        }
        let end = last.map_or_else(|| span.end().clone(), End::Before);
        let mut look = Look {
            span: Span::new(span.start(), end).unwrap_or(span),
            others,
        };
        loop {
            let mut reads = ReadSet::default();
            let past = look.span.end().bound();
            reads.add_range(KeyRange::new(Bound::Included(look.span.start()), past));
            // What a transaction is about to write may be of before.
            let Some(abort) = self.state.locks.conflict(&reads, &WriteBatch::new()) else {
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
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(Option<Abort>, u64), M::Error> {
        let call = graph.keys().map_or_else(
            || call.clone(),
            |held| self.state.opened(call, held).into_owned(),
        );
        let mut burned = 0;
        let ended = self
            .state
            .call(self.version, (&call, None), graph, &mut |note| {
                if let Noted::Burned(fuel) = note {
                    burned = fuel;
                }
                noted(note);
            })?;
        let failed = setup::failed(ended);
        if failed.is_none() && self.state.version < self.version {
            // It wrote nothing, and what the shard knows of it changes.
            let _committed: Outcome = self.state.write(self.version, WriteBatch::new(), noted)?;
        }
        Ok((failed, burned))
    }

    /// What the command came to: the app did what it was to do with the `given`
    /// values, or `failed`, `at` one, for a reason that is noted unless it may
    /// pass.
    fn went_on(
        &mut self,
        failed: Option<Abort>,
        (given, at): (u32, Snag),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        match failed {
            None => Ok(Outcome::Committed(self.version)),
            Some(Abort::Unstarted(reason)) => {
                let stopped = Stopped::new(at, reason);
                self.state.procedures.faltered(self.app, given, stopped);
                self.state.write(self.version, WriteBatch::new(), noted)
            }
            Some(abort) => Ok(Outcome::Aborted(abort)),
        }
    }
}

/// Whether the `value` of `key` is not in the format in which `app`, whose data
/// has `formats`, keeps it as it writes `writing`.
fn is_other(
    app: &AppName,
    key: &[u8],
    value: &[u8],
    (formats, writing): (&Formats, Format),
) -> bool {
    let wanted = app
        .within(key)
        .and_then(|key| formats.of_value(key, writing));
    // One whose format cannot be told is the app's to complain of.
    wanted.is_some_and(|wanted| unmarked(value).map_or(true, |(format, _)| format != wanted))
}
