//! The bodies of the Wasm components a shard's calls ran, by digest, and
//! the apps installed on the shard.
//!
//! A Lua script's body lies in a key of its first name's slot, which no
//! split cuts off from the keys the script touches. A Wasm procedure
//! declares ranges of keys, which belong to no slot, so its body cannot
//! lie among them: the shard keeps it beside its keys instead, as it
//! keeps its clock, and both halves of a split keep every body. A call
//! carries its body the first time a shard runs it, as a script's does.
//! An app's body comes with the [`Install`](super::install::Install)
//! that installs it, but the shard keeps only its digest: the body lies
//! once for the process among its [`modules`]. Both halves of a split
//! keep every app.

pub(crate) mod area;
pub(crate) mod modules;
mod outbox;
mod received;
pub(crate) mod rewriting;
pub(crate) mod running;
pub(crate) mod setups;
pub(crate) mod shadow;
pub(crate) mod usage;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::collections::btree_map::BTreeMap;
use std::io::{self, Write};
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Format;
use oleaph_graph::{EdgeIntents, Touched};

use self::area::asks::Asks;
use self::area::receipts::Receipts;
use self::area::turns::Turns;
use self::modules::{Held, Library, Modules};
use self::outbox::Outbox;
use self::received::Received;
use self::rewriting::{Rewriting, Rewritings, Stopped};
use self::running::leaving::Leaving;
use self::running::{Body, Kept, formats};
use self::setups::{Begun, Setups};
use self::shadow::{Shadowing, Shadows, Trying};
use self::usage::charge::Charge;
use self::usage::{Recount, Spent, Usage};
use crate::across::Deadline;
use crate::command::app::{AppName, Resident};
use crate::command::body::{Access, Digest, Release, Writing};
use crate::command::call::{Call, Duty, Language};
use crate::command::install::{
    Allowance, Config, Curb, DaemonName, Daemons, Debut, Destinations, Editions, Grants, Install,
    Pauses, Pausing, Readings, Reads, Recording, Revision, Searchable, Settings, SignIns, Start,
    Writers,
};
use crate::command::outcall::cause::{Cause, Once};
use crate::command::outcall::heard::Heard;
use crate::command::outcall::journal::{Journal, Told};
use crate::command::outcall::mail::{Mail, MailId};
use crate::command::outcall::message::Delivery;
use crate::command::outcall::{OutcallId, Sent};
use crate::command::script::asked::{Asked, Published};
use crate::command::txn::{KvOp, WriteBatch};
use crate::group;
use crate::outcome::{Abort, Interpreted};
use crate::span::{End, Prefix, Span, Spans};
use crate::version::Version;

/// The context of [`Procedures::fingerprint`].
const FINGERPRINT: &str = "oleaph 2026-12 apps of a shard";

/// The bodies a shard keeps, its apps and who may write it: see the
/// module docs.
///
/// By default none is kept, there are no apps, anyone may write, and calls run
/// within the default fuel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Procedures {
    /// The area of the shard whose apps these are, if they are not the
    /// shard's own: it is no part of what [`Procedures::encode`] writes.
    area: Option<Prefix>,
    bodies: BTreeMap<Digest, Arc<[u8]>>,
    apps: BTreeMap<AppName, Editions>,
    /// The bodies of their versions, for the calls of them.
    held: Held,
    /// No app here is of a version that the space's records named only
    /// before this. The default on a Byzantine fault tolerant shard.
    revision: Revision,
    settings: Settings,
    /// The outcalls that await answers.
    outbox: Outbox,
    /// What each app may reach outside its area, for the apps granted
    /// any.
    grants: BTreeMap<AppName, Grants>,
    /// What the setup of each app is told.
    setups: Setups,
    /// The messages the shard's apps took, until each may no longer be
    /// delivered.
    received: Received,
    /// The daemons that called the shard's apps, and what they were replied.
    heard: Heard,
    /// What each app spent here.
    usage: Usage,
    /// How the apps that do not keep within what their space lets
    /// them spend stand.
    curbs: BTreeMap<AppName, Curb>,
    /// What nobody may ask each app for a while, for those with any such.
    pauses: BTreeMap<AppName, Pauses>,
    /// How many nodes answer the calls of the apps that only read.
    readings: Readings,
    /// The values of the apps that may be in a format of before.
    rewritings: Rewritings,
    /// What the apps answered HTTP requests in this process.
    journal: Journal,
    /// Which of those requests wait for a new version to be tried on.
    shadows: Shadows,
    /// Where it gets its apps' bodies from.
    library: Library,
}

impl Procedures {
    /// What a lane of the state goes by of them: all that calls of its apps run
    /// with, and what each app spent before, but nothing that is awaited.
    pub(crate) fn aside(&self) -> Self {
        Self {
            area: self.area.clone(),
            apps: self.apps.clone(),
            held: self.held.clone(),
            revision: self.revision,
            settings: self.settings.clone(),
            grants: self.grants.clone(),
            setups: self.setups.clone(),
            usage: self.usage.clone(),
            curbs: self.curbs.clone(),
            pauses: self.pauses.clone(),
            readings: self.readings.clone(),
            journal: self.journal.clone(),
            shadows: self.shadows.clone(),
            library: self.library.clone(),
            ..Self::default()
        }
    }

    /// Whether `app` may neither run nor write as much as it likes.
    pub(crate) fn curbs_app(&self, app: &AppName) -> bool {
        self.curb(app) != Curb::Free
    }

    /// Counts what the apps spent in `lanes`, each of which began
    /// [beside](Self::aside) these.
    pub(crate) fn unite(&mut self, lanes: impl IntoIterator<Item = Self>) {
        self.usage.unite(lanes.into_iter().map(|lane| lane.usage));
    }

    /// Gets its apps' bodies from `source` from now on, which has one at
    /// once or not at all.
    pub(crate) fn read_from(&mut self, source: Arc<dyn Modules>) {
        self.library = Library::of(source);
    }

    /// The first body that a call needed and the source it was to
    /// [read from](Self::read_from) did not have.
    pub(crate) fn lacked(&self) -> Option<Digest> {
        self.library.lacked()
    }

    /// `call` as it runs here at `now`, with the body it runs if the shard keeps
    /// it: a call of an app runs the version installed, and carries no
    /// body of its own.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when it calls an app the shard has not
    /// installed, or a version of one it does not keep, [`Abort::Starting`]
    /// when it calls an app that is not set up yet, [`Abort::Misdigested`] when it calls an app and carries
    /// a body, [`Abort::Paused`] when nobody
    /// may ask that of the app for a while, [`Abort::Ungranted`] when it declares keys outside the
    /// app's area that the app is not granted, and [`Abort::Exhausted`]
    /// when the app burned the fuel its space gives it for the period.
    pub(crate) fn resolve(&self, call: &Call, now: Deadline) -> Result<Kept, Abort> {
        if !self.are_where(call) {
            return Err(Abort::Uninstalled);
        }
        // No outcall of an area's is in the outbox: the shard awaits its answer
        // by a key of the area.
        if self.area.is_some() && matches!(call.cause(), Some(Cause::Answer(_))) {
            return Err(Abort::Unanswerable);
        }
        let release = call.installed(|app| self.apps.get(app))?;
        let digest = release.digest();
        let Some(app) = call.app_name() else {
            let carried = self.bodies.get(&digest).cloned();
            let kept = Kept::installed(carried, self.allowance(), release);
            // It is granted nothing, and names keys as they are: so the
            // graph.
            return Ok(kept.reaching(Some(Access::Write)));
        };
        if self.awaits_setup(app) && call.duty() != Some(Duty::Setup) {
            return Err(Abort::Starting);
        }
        let pauses = self.pauses.get(app);
        if let Some(until) = pauses.and_then(|pauses| call.paused(pauses, now)) {
            return Err(Abort::Paused(until));
        }
        if self.curb(app) == Curb::Exhausted {
            return Err(Abort::Exhausted);
        }
        let grants = self.granted(app);
        if !call
            .shared()
            .iter()
            .all(|prefix| grants.admits(prefix, Access::Read))
        {
            return Err(Abort::Ungranted);
        }
        let kept = Kept::installed(self.library.body(digest), self.allowance(), release);
        let noting = self.journal.of(self.resident(app));
        let candidate = self.apps.get(app).and_then(Editions::candidate);
        let noting = noting.serving((call.edition(), call.person()), candidate);
        Ok(kept.reaching(grants.graph()).noted(noting))
    }

    /// The next request to try a new version on, see [`Shadowing`].
    pub(crate) fn shadowing(&self) -> Option<Shadowing> {
        self.shadows.next()
    }

    /// Has the version that is to replace the one that replied `reply` to
    /// `call`, which ran with `kept`, at `at` be tried on it too, if that is how
    /// far it is.
    pub(crate) fn answered(&self, (call, kept): (&Call, &Kept), reply: &Interpreted, at: Deadline) {
        if let Some(candidate) = kept.untried()
            && let Some(app) = call.app_name()
            && call.is_answered_by(reply)
        {
            let app = Resident::new(call.place(), app);
            self.shadows.offer(app, Shadowing::new(candidate, call, at));
        }
    }

    /// Notes what they answer where `shard`, on which they are too, does.
    pub(crate) fn noting_as(self, shard: &Self) -> Self {
        Self {
            journal: shard.journal.clone(),
            shadows: shard.shadows.clone(),
            ..self
        }
    }

    /// Which app of all on the shard `app` is, one of these.
    fn resident(&self, app: &AppName) -> Resident {
        Resident::new(self.area.as_ref(), app)
    }

    /// What `shadowing` runs with to be tried as `trying` says: nothing when
    /// it no longer runs, or the version to try is no longer how far it was.
    pub(crate) fn in_shadow(&self, shadowing: &Shadowing, trying: Trying) -> Option<Kept> {
        let app = shadowing.call().app_name()?;
        let editions = self.apps.get(app)?;
        let candidate = editions.candidate();
        let candidate = candidate.filter(|candidate| *candidate == shadowing.candidate())?;
        let before = self.resolve(shadowing.call(), shadowing.at()).ok()?;
        let noting = match trying {
            Trying::Before => return Some(before.unseen(None)),
            Trying::After => None,
            Trying::AfterForGood => {
                let noting = self.journal.of(self.resident(app));
                Some(noting.shadowing(candidate, shadowing.call().person()))
            }
        };
        let release = editions.releasing(candidate.digest());
        let body = self.library.body(release.digest());
        let after = Kept::installed(body, before.allowance(), release);
        Some(after.reaching(before.granted()).unseen(noting))
    }

    /// Whether `app` is installed and not set up yet.
    fn awaits_setup(&self, app: &AppName) -> bool {
        let installed = self.apps.get(app);
        installed.is_some_and(|editions| matches!(editions.start(), Start::Starting(_)))
    }

    /// What `app`, of an area or one of these, answered HTTP requests in this
    /// process.
    pub(crate) fn told(&self, (area, app): (Option<&Prefix>, &AppName)) -> Told {
        self.journal.told(&Resident::new(area, app))
    }

    /// `call` as it runs on a shard of `held`: the call of an HTTP handler, or
    /// one that the shard has an app make, also reaches the keys its app's grants open that lie in
    /// `held`, see [`Call::opened`]. A grant's keys that lie partly on
    /// another shard stay out of reach, as the shared keys of any call
    /// that does not fit one shard do.
    pub(crate) fn opening<'call>(&self, call: &'call Call, held: &Spans) -> Cow<'call, Call> {
        let asks = (call.is_web() || call.duty().is_some()) && self.are_where(call);
        let Some(app) = call.app_name().filter(|_| asks) else {
            return Cow::Borrowed(call);
        };
        let prefixes: Vec<Vec<u8>> = self
            .granted(app)
            .prefixes()
            .filter(|prefix| held.holds(Bound::Included(prefix), End::past_prefix(prefix).bound()))
            .map(<[u8]>::to_vec)
            .collect();
        if prefixes.is_empty() {
            return Cow::Borrowed(call);
        }
        Cow::Owned(call.clone().opened(prefixes))
    }

    /// Takes in what `call`, which ran at `at`, replied `reply` and
    /// `touched` the graph, asks of the shard besides its writes, `writes`: the outcalls among
    /// `asked`, the body it carried, which the shard keeps beside its keys
    /// from now on, and that it ran, if it is to run once. Returns the
    /// messages it publishes, which the shard does not keep, and the timers it
    /// sets, if keys of its area are to say so ([`Procedures::asks`]).
    ///
    /// # Errors
    ///
    /// [`Abort::Ungranted`] when a call of an app writes a key outside
    /// its area that no grant lets it write, [`Abort::Full`] when it
    /// writes, or changes the graph, while its area stores more than its
    /// space lets it,
    /// [`Abort::Guarded`] when another call writes an app's area,
    /// [`Abort::Unanswerable`] when a call of no app asks for outcalls or
    /// publishes, or one of an area for more than timers and
    /// messages to apps, and
    /// [`Abort::Overposted`] when it asks more of daemons than there is room
    /// for. Nothing changes then.
    pub(crate) fn ran(
        &mut self,
        (at, now): (Version, Deadline),
        call: &Call,
        (reply, writes, touched): (&Interpreted, &WriteBatch, &Touched),
        asked: Asked,
    ) -> Result<(Vec<Published>, Vec<Sent>), Abort> {
        if self.oversteps(call, writes) {
            return Err(Abort::Ungranted);
        }
        let by_app = call.app_name();
        // What is rewritten was kept already: an app that is full may do it.
        let adds = call.duty() != Some(Duty::Rewriting);
        if let Some(app) = by_app.filter(|_| adds) {
            self.admits(app, writes)?;
            if !touched.is_read_only() && self.curb(app) == Curb::Full {
                return Err(Abort::Full);
            }
        }
        // A call of an app writes only its own area and what its grants
        // open: it declares no other key.
        if by_app.is_none() && self.guards(writes) {
            return Err(Abort::Guarded);
        }
        if by_app.is_none() && !asked.is_empty() {
            return Err(Abort::Unanswerable);
        }
        self.outbox.admits(asked.outcalls())?;
        let (outcalls, published) = asked.into_parts();
        let sent = by_app.into_iter().flat_map(|app| {
            let each = outcalls.iter().cloned();
            each.map(|outcall| Sent::new(app.clone(), outcall).of_person(call.person()))
        });
        let timers = if self.area.is_some() {
            sent.collect()
        } else {
            let home = call.home();
            self.outbox
                .put((at, now), sent.map(|one| (home.clone(), one)));
            Vec::new()
        };
        if let (true, Some(body), Some(digest)) = (call.is_beside(), call.body(), call.digest()) {
            self.keep(digest, body);
        }
        // Of an area, a key says so.
        if let Some(ran) = call.once(reply).filter(|_| self.area.is_none()) {
            self.note(ran, (at, now));
        }
        Ok((published, timers))
    }

    /// Where what calls of the apps ask for is kept, if they are an area's: its
    /// keys say so.
    pub(crate) fn asks(&self) -> Option<Asks<'_>> {
        self.area.as_ref().map(Asks::of)
    }

    /// Which messages calls of the apps took, if they are an area's: its keys
    /// say so.
    pub(crate) fn receipts(&self) -> Option<Receipts<'_>> {
        self.area.as_ref().map(Receipts::of)
    }

    /// Which calls of daemons the apps ran, if they are an area's: its keys say
    /// so.
    pub(crate) fn turns(&self) -> Option<Turns<'_>> {
        self.area.as_ref().map(Turns::of)
    }

    /// Whether a call of an app writes, in `writes`, a key outside the
    /// app's area that no grant lets it write.
    fn oversteps(&self, call: &Call, writes: &WriteBatch) -> bool {
        call.app_name()
            .is_some_and(|app| self.steps_out(app, writes))
    }

    /// Whether `writes` holds a key outside the area of `app` that its
    /// grants do not open, by the key or as one beside the graph, or a value
    /// that charges another app.
    fn steps_out(&self, app: &AppName, writes: &WriteBatch) -> bool {
        let (area, grants) = (self.place(app.area()), self.granted(app));
        writes.ops().iter().any(|op| {
            let key = op.key();
            let of_graph = grants.graph() == Some(Access::Write) && group::is_beside_graph(key);
            let granted = grants.admits(key, Access::Write) && !group::is_set_up(key);
            let outside = !key.starts_with(&area) && !granted && !of_graph;
            let charges_another = match op {
                KvOp::Put { value, .. } => {
                    Charge::of(key, value).is_some_and(|charge| charge.app() != app)
                }
                KvOp::Delete { .. } => false,
            };
            outside || charges_another
        })
    }

    /// Whether the grants of `app` do not let it do `drawn` in the graph.
    fn draws_past(&self, app: &AppName, drawn: &EdgeIntents) -> bool {
        match self.granted(app).graph() {
            Some(Access::Write) => false,
            Some(Access::Read) => !drawn.is_read_only(),
            None => !drawn.is_empty(),
        }
    }

    /// Whether a part of a transaction across shards that a call of `app`
    /// as the version `release` wrote may write `writes` and do `drawn` in
    /// the graph here.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when the app is not installed here,
    /// [`Abort::Starting`] when it is not set up yet,
    /// [`Abort::Reinstalled`] when it runs that version no more, or writes
    /// another format,
    /// [`Abort::Ungranted`] when `writes` holds a key outside its area
    /// that its grants do not open, or they do not let it do `drawn` in the
    /// graph, and [`Abort::Full`] or
    /// [`Abort::Exhausted`] when it spent more than its space lets it.
    pub(crate) fn written_by(
        &self,
        app: &AppName,
        release: Release,
        (writes, drawn): (&WriteBatch, &EdgeIntents),
    ) -> Result<(), Abort> {
        match self.apps.get(app) {
            None => Err(Abort::Uninstalled),
            Some(_) if self.awaits_setup(app) => Err(Abort::Starting),
            Some(installed) if !installed.runs(release) => Err(Abort::Reinstalled),
            Some(_) if self.steps_out(app, writes) || self.draws_past(app, drawn) => {
                Err(Abort::Ungranted)
            }
            Some(_) => self.admits(app, writes),
        }
    }

    /// Whether there is room for what `left` leaves here.
    ///
    /// # Errors
    ///
    /// [`Abort::Overposted`] when it asks more of daemons than there is.
    pub(crate) fn holds(&self, left: &Leaving) -> Result<(), Abort> {
        self.outbox.admits(left.outcalls())
    }

    /// Whether `app`, as it stands, may write `writes`.
    ///
    /// # Errors
    ///
    /// [`Abort::Exhausted`] when it burned the fuel of the period, and
    /// [`Abort::Full`] when it stores more than it may and writes.
    fn admits(&self, app: &AppName, writes: &WriteBatch) -> Result<(), Abort> {
        match self.curb(app) {
            Curb::Free => Ok(()),
            Curb::Full if writes.ops().is_empty() => Ok(()),
            Curb::Full => Err(Abort::Full),
            Curb::Exhausted => Err(Abort::Exhausted),
        }
    }

    /// What curbs `app`, for what it spent beyond what its space lets it.
    fn curb(&self, app: &AppName) -> Curb {
        self.curbs.get(app).copied().unwrap_or_default()
    }

    /// The apps that spent more than their space lets them, each with
    /// what curbs it.
    pub(crate) fn curbs(&self) -> impl Iterator<Item = (&AppName, Curb)> {
        self.curbs.iter().map(|(app, curb)| (app, *curb))
    }

    /// What nobody may ask each app for a while, for those with any such.
    pub(crate) fn pauses(&self) -> impl Iterator<Item = (&AppName, &Pauses)> {
        self.pauses.iter()
    }

    /// What nobody may ask `app` for a while.
    pub(crate) fn pauses_of(&self, app: &AppName) -> Pauses {
        self.pauses.get(app).cloned().unwrap_or_default()
    }

    /// What nobody may ask `app` for a while changes as `pausing` says.
    fn pause(&mut self, app: AppName, pausing: Pausing) {
        let mut pauses = self.pauses.remove(&app).unwrap_or_default();
        pauses.change(pausing);
        if pauses != Pauses::NONE {
            let _none = self.pauses.insert(app, pauses);
        }
    }

    /// What a call may use.
    pub(crate) const fn allowance(&self) -> Allowance {
        self.settings.allowance()
    }

    /// Where the shard's apps may call out to.
    pub(crate) const fn destinations(&self) -> &Destinations {
        self.settings.destinations()
    }

    /// The daemons of other spaces that may call the shard's apps.
    pub(crate) const fn outsiders(&self) -> &Daemons {
        self.settings.daemons()
    }

    /// The apps whose sign-ins the shard's apps take.
    pub(crate) const fn sign_ins(&self) -> &SignIns {
        self.settings.sign_ins()
    }

    /// Whether the shard's replicas index its values for search.
    pub(crate) const fn searchable(&self) -> Searchable {
        self.settings.searchable()
    }

    /// Whether the shard's replicas keep what each write changed.
    pub(crate) const fn recording(&self) -> Recording {
        self.settings.recording()
    }

    /// Who may write the shard's keys.
    pub(crate) const fn writers(&self) -> Writers {
        self.settings.writers()
    }

    /// Whether `writes` writes where only apps may: anywhere, on a shard
    /// only apps may write, or else in the area of an app installed,
    /// which only the app's own calls write, or where the shard itself says
    /// that an app is set up.
    pub(crate) fn guards(&self, writes: &WriteBatch) -> bool {
        let mut keys = writes.ops().iter().map(KvOp::key);
        match self.writers() {
            Writers::Apps => keys.next().is_some(),
            Writers::Anyone => keys.any(|key| self.keeps(key)),
        }
    }

    /// What `app` may reach outside its area.
    pub(crate) fn granted(&self, app: &AppName) -> &Grants {
        static NONE: Grants = Grants::NONE;
        self.grants.get(app).unwrap_or(&NONE)
    }

    /// The apps granted keys outside their areas, each with its grants.
    pub(crate) fn grants(&self) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.grants.iter()
    }

    /// How many nodes answer the calls of `app` that only read.
    pub(crate) fn reads(&self, app: &AppName) -> Reads {
        self.readings.of(app)
    }

    /// The apps installed, each with the versions of it kept.
    pub(crate) fn apps(&self) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.apps.iter()
    }

    /// The apps whose setups are told anything, each with what.
    pub(crate) fn configs(&self) -> impl Iterator<Item = (&AppName, &Config)> {
        self.setups.iter()
    }

    /// Makes the change `install` says, which installs `app`, but for the
    /// app's setup: returns the call that runs it. Whether it ran is
    /// [settled](Self::settle) next.
    pub(crate) fn begin(&mut self, app: AppName, install: Install) -> (Begun, Call) {
        let before = self.apps.get(&app).cloned();
        let rewriting = self.rewritings.of(&app).cloned();
        self.install(install);
        let setup = self.setups.call(&app);
        let setup = self.own(setup);
        (Begun::new(app, before, rewriting), setup)
    }

    /// The app that `begun` installed takes calls from now on, or it is as it
    /// was before where its setup came to `failed`.
    pub(crate) fn settle(&mut self, begun: Begun, failed: Option<&Abort>) {
        let (app, before, rewriting) = begun.into_parts();
        if failed.is_some() {
            self.rewritings.restore(&app, rewriting);
        }
        let now = match failed {
            None => self.apps.remove(&app).map(|kept| kept.at(Start::Running)),
            Some(_) => before,
        };
        let _was = match now {
            Some(editions) => self.apps.insert(app, editions),
            None => self.apps.remove(&app),
        };
        self.hold();
    }

    /// The app has the version of `body`, as `debut` says: one that is not
    /// installed is not tried.
    fn takes(&mut self, app: AppName, body: Vec<u8>, debut: Debut) {
        let body: Arc<[u8]> = Arc::from(body);
        let digest = Digest::component(&body);
        let editions = match (self.apps.get(&app), debut) {
            (Some(kept), _) => {
                let mut kept = kept.clone();
                kept.take(digest, debut);
                kept
            }
            (None, Debut::Live | Debut::Leaving(_)) => {
                let body = Body::new(digest, &body, self.allowance());
                Editions::new(digest).writes(begun(body))
            }
            (None, Debut::Trial) => return,
        };
        self.put(app, editions);
        // It stays, as it is held by now.
        modules::keep(digest, body);
    }

    /// The app has `editions` from now on. Where they write another format
    /// than those of before, none of its values was looked at; and another
    /// version may do what the last could not.
    fn put(&mut self, app: AppName, editions: Editions) {
        let before = self.apps.get(&app);
        let changed = before.map_or(0, |kept| kept.writing().changed());
        if editions.writing().changed() > changed {
            self.rewritings.begin(&app);
        } else if before.is_none_or(|kept| kept.live() != editions.live()) {
            self.rewritings.resume(&app);
        }
        let _was = self.apps.insert(app, editions);
        self.hold();
    }

    /// The app writes its data in `format` from now on.
    pub(crate) fn write_in(&mut self, app: &AppName, format: Format) {
        let kept = self.apps.get(app).cloned();
        if let Some(kept) = kept.filter(|kept| kept.writing().format() != format) {
            let writing = kept.writing().switched(format);
            self.put(app.clone(), kept.writes(writing));
        }
    }

    /// The version that `app` runs, if it is installed.
    pub(crate) fn running(&self, app: &AppName) -> Option<Release> {
        let editions = self.apps.get(app)?;
        Some(editions.releasing(editions.live()))
    }

    /// The version that some people of `app` get before the others, if any.
    pub(crate) fn candidate(&self, app: &AppName) -> Option<Digest> {
        let candidate = self.apps.get(app)?.candidate()?;
        Some(candidate.digest())
    }

    /// The values that `app` has here in a format of before, as far as is
    /// known.
    pub(crate) fn rewriting(&self, app: &AppName) -> Option<&Rewriting> {
        self.rewritings.of(app)
    }

    /// The same of every app that has some, in name order.
    pub(crate) fn rewritings(&self) -> impl Iterator<Item = (&AppName, &Rewriting)> {
        self.rewritings.iter()
    }

    /// The apps with values left that did not stop at one.
    pub(crate) fn going_on(&self) -> BTreeSet<AppName> {
        let left = self.rewritings();
        let left = left.filter(|(_, rewriting)| rewriting.stopped().is_none());
        left.map(|(app, _)| app.clone()).collect()
    }

    /// The values of `app` in `span` are in the format it writes, after calls
    /// that burned `burned` fuel.
    pub(crate) fn looked(&mut self, app: &AppName, span: &Span, burned: u64) {
        self.rewritings.looked(app, span, burned);
    }

    /// The app could not rewrite the `given` values that it was given at once,
    /// or do what a change does once: it stops as `stopped` says unless it can
    /// be given fewer.
    pub(crate) fn faltered(&mut self, app: &AppName, given: u32, stopped: Stopped) {
        self.rewritings.faltered(app, given, stopped);
    }

    /// The keys of `span` went to another shard.
    pub(crate) fn gave(&mut self, span: &Span) {
        self.rewritings.give(span);
    }

    /// The keys of `span` came from another shard: they may hold values in a
    /// format of before.
    pub(crate) fn took(&mut self, span: &Span) {
        let came = Spans::from(span);
        let changed = |kept: &Editions| kept.writing().changed() > 0;
        for (app, _) in self.apps.iter().filter(|(_, kept)| changed(kept)) {
            self.rewritings.add(app, &came);
        }
        self.hold();
    }

    /// Has the process keep the bodies of the versions that the apps have
    /// now, and those alone.
    fn hold(&mut self) {
        self.held = holding(&self.apps);
    }

    /// The revision of the space's records whose apps are installed here.
    pub(crate) const fn revision(&self) -> Revision {
        self.revision
    }

    /// Keeps nothing of `app` beside its keys, which is not installed any
    /// more.
    fn forgo(&mut self, app: &AppName) {
        let _granted = self.grants.remove(app);
        self.setups.forget(app);
        self.readings.choose(app, Reads::Agreed);
        let _stood = self.curbs.remove(app);
        let _paused = self.pauses.remove(app);
        self.rewritings.restore(app, None);
        let app = self.resident(app);
        self.journal.forget(&app);
        self.shadows.forget(&app);
    }

    /// Whether what `install` changes is here: the app it tries a version
    /// of, or the version it switches to. The apps to set up an app among are
    /// not when later records replaced them, which may not name its version
    /// any more.
    pub(crate) fn meets(&self, install: &Install) -> bool {
        match install {
            Install::Trial { app, .. } | Install::Rewriting(app) => self.apps.contains_key(app),
            Install::Switch { app, digest } | Install::Format { app, with: digest } => {
                let kept = self.apps.get(app);
                kept.is_some_and(|editions| editions.roles().any(|(_, held)| held == *digest))
            }
            Install::Setup {
                revision,
                app,
                editions,
            } => self.revision <= *revision && editions.are_news(self.apps.get(app)),
            Install::App { .. }
            | Install::Leaving { .. }
            | Install::Removal(_)
            | Install::Erasure(_)
            | Install::Writers(_)
            | Install::Fuel(_)
            | Install::ReadFuel(_)
            | Install::Heap(_)
            | Install::Bodies(_)
            | Install::Destinations(_)
            | Install::Daemons(_)
            | Install::SignIns(_)
            | Install::Searchable(_)
            | Install::Recording(_)
            | Install::Grants { .. }
            | Install::Config { .. }
            | Install::Curb { .. }
            | Install::Limits { .. }
            | Install::Pause { .. }
            | Install::Reads { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_)
            | Install::Steer { .. }
            | Install::Enrolment { .. }
            | Install::Dismissal(_)
            | Install::Approval { .. }
            | Install::Versions(_) => true,
            // Of other apps than these.
            Install::Within { .. } => false,
        }
    }

    /// Makes the change `install` says, if it [`meets`](Self::meets) what is
    /// here.
    pub(crate) fn install(&mut self, install: Install) {
        match install {
            Install::App { app, body } => self.takes(app, body, Debut::Live),
            Install::Trial { app, body } => self.takes(app, body, Debut::Trial),
            Install::Leaving { app, body, format } => {
                self.takes(app, body, Debut::Leaving(format));
            }
            Install::Switch { app, digest } => {
                let kept = self.apps.get(&app).cloned();
                if let Some(mut editions) = kept
                    && editions.switch(digest)
                {
                    self.put(app, editions);
                }
            }
            Install::Versions(lineup) => {
                let (gone, new) = lineup.renews(&self.apps, &mut self.revision);
                for app in gone {
                    let _was = self.apps.remove(&app);
                    self.forgo(&app);
                }
                for (app, editions) in new {
                    self.put(app, editions);
                }
                self.hold();
                self.library
                    .expect(self.apps.values().flat_map(Editions::running));
            }
            Install::Setup { app, editions, .. } => {
                let running: Vec<Digest> = editions.running().collect();
                self.put(app, editions);
                self.library.expect(running);
            }
            Install::Removal(app) | Install::Erasure(app) => {
                let _was = self.apps.remove(&app);
                self.hold();
                self.forgo(&app);
            }
            Install::Curb {
                app,
                curb: Curb::Free,
            } => {
                let _was = self.curbs.remove(&app);
            }
            Install::Curb { app, curb } => {
                let _was = self.curbs.insert(app, curb);
            }
            Install::Pause { app, pausing } => self.pause(app, pausing),
            Install::Config { app, config } => self.setups.tell(app, config),
            Install::Reads { app, reads } => self.readings.choose(&app, reads),
            Install::Grants { app, grants } if grants == Grants::NONE => {
                let _was = self.grants.remove(&app);
            }
            Install::Grants { app, grants } => {
                let _was = self.grants.insert(app, grants);
            }
            // The shard's state does it, with the app's calls. And the meta
            // shard judges by an app's limits, and admits its
            // versions by the space's sizes; the ledger of a Byzantine
            // fault tolerant shard puts a body together and keeps the
            // publishers: a shard takes no notice.
            Install::Limits { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_)
            | Install::Rewriting(_)
            | Install::Format { .. }
            | Install::Enrolment { .. }
            | Install::Dismissal(_)
            | Install::Approval { .. }
            | Install::Steer { .. }
            | Install::Within { .. } => {}
            setting @ (Install::Writers(_)
            | Install::Fuel(_)
            | Install::ReadFuel(_)
            | Install::Heap(_)
            | Install::Bodies(_)
            | Install::Destinations(_)
            | Install::Daemons(_)
            | Install::SignIns(_)
            | Install::Searchable(_)
            | Install::Recording(_)) => self.settings.set(setting),
        }
    }

    /// Notes that a call which is to run once did, applied at `at` on the
    /// shard's clock `now`.
    fn note(&mut self, ran: Once, at: (Version, Deadline)) {
        match ran {
            Once::Message(took) => self.received.took(took, at),
            Once::Answer(id) => self.forget(id),
            Once::Daemon(served) => self.heard.served(served, at.0),
        }
    }

    /// Awaits no answer to the outcall `id` any more.
    pub(crate) fn forget(&mut self, id: OutcallId) {
        self.outbox.forget(id);
    }

    /// The outcall `id`, which awaits an answer that may come at `now`.
    ///
    /// # Errors
    ///
    /// [`Abort::Unawaited`] when the outbox does not hold it, and
    /// [`Abort::Early`] when it is a timer not due by `now`, which the
    /// outbox keeps.
    pub(crate) fn awaiting(&self, id: OutcallId, now: Deadline) -> Result<&Sent, Abort> {
        let sent = self.outbox.get(id).ok_or(Abort::Unawaited)?;
        if sent.outcall().due().is_some_and(|due| now < due) {
            return Err(Abort::Early);
        }
        Ok(sent)
    }

    /// The outcalls awaiting answers, in the order they were asked for.
    pub(crate) fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.outbox.iter()
    }

    /// The outcall that is the mail `id`, if it awaits an answer, and the
    /// mail.
    pub(crate) fn posted(&self, id: MailId) -> Option<(OutcallId, &Mail)> {
        let id = self.outbox.mail(id)?;
        Some((id, self.outbox.get(id)?.outcall().mail()?))
    }

    /// The daemons whose mailboxes may hold something of the shard's apps.
    pub(crate) fn daemons(&self) -> impl Iterator<Item = &DaemonName> {
        self.outbox.daemons()
    }

    /// The outcall `id`, if it awaits an answer.
    pub(crate) fn awaited(&self, id: OutcallId) -> Option<&Sent> {
        self.outbox.get(id)
    }

    /// What the half of a split from `at` on keeps: every body and app, all
    /// that this half does of the daemons it heard of,
    /// the outcalls whose handlers' first keys lie there, which this half
    /// then no longer awaits, and the bytes `held` its keys hold, which
    /// this half then no longer counts.
    pub(crate) fn split_off(&mut self, at: &[u8], held: Usage) -> Self {
        Self {
            outbox: self.outbox.split_off(at),
            received: self.received.split_off(at),
            usage: self.usage.split_off(held),
            rewritings: self.rewritings.split_off(at),
            journal: Journal::default(),
            shadows: Shadows::default(),
            ..self.clone()
        }
    }

    /// Takes over what `other`, of a shard whose keys came here at `at`,
    /// keeps for the same apps: the bodies, the outcalls it awaits, in the
    /// order they were asked for, the messages it took, the daemons it heard
    /// of and the fuel burned.
    /// The apps installed, and what they may do, stay as they are here.
    pub(crate) fn join(&mut self, other: Self, at: Version) {
        self.bodies.extend(other.bodies);
        self.outbox.join(&other.outbox, at);
        self.received.join(&other.received);
        self.heard.join(&other.heard);
        self.usage.join(&other.usage);
    }

    /// Whether an app awaits an answer, or remembers at `now` a message it
    /// took, by a handler whose first key is in `span`, or a daemon called an
    /// app that has keys there: nothing carries any of that to another shard.
    pub(crate) fn is_at_work_in(&self, span: &Span, now: Deadline) -> bool {
        self.outbox.is_from(span) || self.received.is_from(span, now) || self.heard.is_of(span)
    }

    /// The digest of the apps installed, the settings they run by and what
    /// they are granted, which every shard of a space has alike once
    /// each was told.
    pub(crate) fn fingerprint(&self) -> io::Result<[u8; 32]> {
        let mut encoded = Vec::new();
        for (app, editions) in &self.apps {
            app.encode(&mut encoded).map_err(io::Error::other)?;
            editions.encode(&mut encoded);
        }
        // Where the names end, whatever comes after.
        put_bytes(&mut encoded, &[])?;
        self.settings
            .encode(&mut encoded)
            .map_err(io::Error::other)?;
        for (app, grants) in &self.grants {
            let granting = Install::Grants {
                app: app.clone(),
                grants: grants.clone(),
            };
            granting.encode(&mut encoded).map_err(io::Error::other)?;
        }
        self.setups.encode_all(&mut encoded)?;
        self.readings.encode(&mut encoded)?;
        Ok(blake3::derive_key(FINGERPRINT, &encoded))
    }

    /// Counts a write of `key`, whose newest value was `before`, or none,
    /// and now is `after`.
    ///
    /// What it counted against an app, and counts now, if that changed.
    pub(crate) fn wrote(
        &mut self,
        key: &[u8],
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> Option<Recount> {
        self.usage.wrote(key, before, after)
    }

    /// Counts `fuel` burned by a call of `app`.
    pub(crate) fn burned(&mut self, app: &AppName, fuel: u64) {
        self.usage.burned(app, fuel);
    }

    /// What each app spent here, in name order.
    pub(crate) fn usage(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.usage.iter()
    }

    /// Whether a call may take the message of `delivery` at `now`: see
    /// [`Received::admit`].
    pub(crate) fn admit(
        &self,
        delivery: Delivery,
        now: Deadline,
    ) -> Result<Option<(Version, Interpreted)>, Abort> {
        self.received.admit(delivery, now)
    }

    /// Whether a call that `cause` brought may run at `now`: `None` when it
    /// may, or the version and reply of the call that it is again.
    ///
    /// # Errors
    ///
    /// As [`Received::admit`] says of a message, [`Procedures::awaiting`] of
    /// an answer, and [`Heard::admit`] of a daemon's call.
    pub(crate) fn unmet(
        &self,
        cause: &Cause,
        now: Deadline,
    ) -> Result<Option<(Version, Interpreted)>, Abort> {
        match cause {
            Cause::Message(delivery) => self.admit(*delivery, now),
            Cause::Answer(id) => self.awaiting(*id, now).map(|_sent| None),
            Cause::Daemon(call) => self.heard.admit(call),
        }
    }

    /// The version and reply of the call that `cause` brought before, if one
    /// ran and the shard remembers it: it keeps no reply to an answer.
    pub(crate) fn recall(&self, cause: &Cause) -> Option<(Version, Interpreted)> {
        match cause {
            Cause::Message(delivery) => self.received.recall(*delivery),
            Cause::Answer(_) => None,
            Cause::Daemon(call) => self.heard.recall(call),
        }
    }

    /// Keeps what a call across shards that committed at `at`, on the
    /// shard's clock `now`, leaves here, as [`Procedures::ran`] does for one
    /// on this shard alone. Returns the messages it publishes.
    pub(crate) fn leave(
        &mut self,
        left: Leaving,
        (at, now): (Version, Deadline),
    ) -> Vec<Published> {
        let (ran, published, sent) = left.into_parts();
        if let Some(ran) = ran {
            self.note(ran, (at, now));
        }
        self.outbox.put((at, now), sent);
        published
    }

    /// The body of `digest`, if a call that ran here carried it or this
    /// process has it as an app's, fetching none.
    pub(crate) fn get(&self, digest: Digest) -> Option<Arc<[u8]>> {
        self.bodies
            .get(&digest)
            .cloned()
            .or_else(|| modules::had(digest))
    }

    /// Keeps `body` as the body of `digest`, unless it keeps one already.
    fn keep(&mut self, digest: Digest, body: &[u8]) {
        let _kept = self.bodies.entry(digest).or_insert_with(|| body.into());
    }

    /// Writes `count u32 | (digest | body)*`, in digest order, each
    /// body length prefixed, then `count u32 | (app | versions)*` in
    /// name order, then their revision u64 and the settings, as
    /// [`Settings`] encodes them, the outcalls, as [`Outbox`] does,
    /// `count u32 | grants*` in app name
    /// order, each as the [`Install::Grants`] that made it, then the
    /// messages taken, the daemons heard of and what each app spent, as
    /// [`Received`], [`Heard`] and [`Usage`] encode them, `count u32 | curb*` in
    /// app name order, each as the [`Install::Curb`] that made it, the pauses
    /// in the same way as an [`Install::Pause`] of them, and what
    /// the setups are told, which values are to be rewritten and how reads are
    /// answered, as [`Setups`], [`Rewritings`] and [`Readings`] encode them.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.bodies.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        let mut buffer = Vec::new();
        for (digest, body) in &self.bodies {
            buffer.clear();
            digest.encode(&mut buffer);
            put_bytes(&mut buffer, body).map_err(io::Error::other)?;
            out.write_all(&buffer)?;
        }
        buffer.clear();
        let apps = u32::try_from(self.apps.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&apps.to_le_bytes());
        for (app, editions) in &self.apps {
            app.encode(&mut buffer).map_err(io::Error::other)?;
            editions.encode(&mut buffer);
        }
        buffer.extend_from_slice(&self.revision.get().to_le_bytes());
        self.settings
            .encode(&mut buffer)
            .map_err(io::Error::other)?;
        self.outbox.encode(&mut buffer)?;
        put_each(&mut buffer, &self.grants, |app, grants| {
            let grants = grants.clone();
            Install::Grants { app, grants }
        })?;
        self.received.encode(&mut buffer)?;
        self.heard.encode(&mut buffer)?;
        self.usage.encode(&mut buffer)?;
        put_each(&mut buffer, &self.curbs, |app, &curb| Install::Curb {
            app,
            curb,
        })?;
        put_each(&mut buffer, &self.pauses, |app, pauses| {
            let pausing = Pausing::Only(pauses.clone());
            Install::Pause { app, pausing }
        })?;
        self.setups.encode(&mut buffer)?;
        self.rewritings.encode(&mut buffer)?;
        self.readings.encode(&mut buffer)?;
        out.write_all(&buffer)
    }

    /// Reads what [`Procedures::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the digests or the apps are out of
    /// order, or a digest is not its body's.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut bodies = BTreeMap::new();
        let mut last = None;
        for _ in 0..reader.read::<u32>()? {
            let digest = Digest::decode(reader)?;
            let body = reader.bytes()?;
            if last.is_some_and(|last| last >= digest) || !digest.names_component(body) {
                return Err(DecodeError::Invalid);
            }
            last = Some(digest);
            let _new = bodies.insert(digest, Arc::from(body));
        }
        let mut apps: BTreeMap<AppName, Editions> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let app = AppName::decode(reader)?;
            let editions = Editions::decode(reader)?;
            let in_order = apps
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order {
                return Err(DecodeError::Invalid);
            }
            let _new = apps.insert(app, editions);
        }
        // A head read back from a snapshot names apps whose bodies this
        // process may lack: fetch them ahead of their first calls.
        let held = holding(&apps);
        let library = Library::default();
        library.expect(apps.values().flat_map(Editions::running));
        let revision = Revision::new(reader.read()?);
        let settings = Settings::decode(reader)?;
        let outbox = Outbox::decode(reader)?;
        let grants = read_each(reader, |install| {
            let Install::Grants { app, grants } = install else {
                return None;
            };
            Some((app, grants))
        })?;
        let received = Received::decode(reader)?;
        let heard = Heard::decode(reader)?;
        let usage = Usage::decode(reader)?;
        let curbs = read_each(reader, |install| {
            let Install::Curb { app, curb } = install else {
                return None;
            };
            Some((app, curb))
        })?;
        let pauses = read_each(reader, |install| {
            let Install::Pause {
                app,
                pausing: Pausing::Only(pauses),
            } = install
            else {
                return None;
            };
            Some((app, pauses))
        })?;
        let setups = Setups::decode(reader)?;
        let rewritings = Rewritings::decode(reader)?;
        let readings = Readings::decode(reader)?;
        Ok(Self {
            area: None,
            bodies,
            apps,
            held,
            revision,
            settings,
            outbox,
            grants,
            setups,
            received,
            heard,
            usage,
            curbs,
            pauses,
            readings,
            rewritings,
            journal: Journal::default(),
            shadows: Shadows::default(),
            library,
        })
    }

    /// Whether these are the apps that `call` calls one of, if it calls one.
    pub(super) fn are_where(&self, call: &Call) -> bool {
        call.app_name().is_none() || call.place() == self.area.as_ref()
    }

    /// Whether they are those of an area, not the shard's own.
    pub(crate) const fn are_of_area(&self) -> bool {
        self.area.is_some()
    }

    /// The key the shard holds `key` under, one these apps know.
    pub(crate) fn place(&self, key: Vec<u8>) -> Vec<u8> {
        match &self.area {
            Some(area) => area.key(&key),
            None => key,
        }
    }

    /// The key these apps know that the shard holds under `key`, if that is
    /// one.
    pub(crate) fn known<'key>(&self, key: &'key [u8]) -> Option<&'key [u8]> {
        self.area.as_ref().map_or(Some(key), |area| area.strip(key))
    }

    /// The keys the shard holds those of `span` under, keys these apps know.
    pub(crate) fn placed(&self, span: &Span) -> Option<Span> {
        let area = self.area.as_ref();
        area.map_or_else(|| Some(span.clone()), |area| area.span(span))
    }

    /// `call`, which the shard makes of one of these apps.
    pub(crate) fn own(&self, call: Call) -> Call {
        match &self.area {
            Some(area) => call.within(area.clone()),
            None => call,
        }
    }

    /// Whether only the app that `key` is of writes it, or the shard: it lies
    /// in the area of one installed, or says what is, or that one is set up.
    pub(super) fn keeps(&self, key: &[u8]) -> bool {
        self.known(key).is_some_and(|own| {
            let is_shards = self.area.is_some() && group::is_of_all_apps(own);
            let owner = || AppName::owning(own);
            is_shards
                || group::is_set_up(own)
                || owner().is_some_and(|app| self.apps.contains_key(app))
        })
    }

    /// The record of them, for the key [`Installed::key`] names.
    ///
    /// # Errors
    ///
    /// When there is too much to count.
    pub(crate) fn record(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }
}

/// Appends `count u32`, and what `install` says of what each app of `told` has,
/// in name order.
fn put_each<V>(
    out: &mut Vec<u8>,
    told: &BTreeMap<AppName, V>,
    install: impl Fn(AppName, &V) -> Install,
) -> io::Result<()> {
    let count = u32::try_from(told.len()).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    told.iter().try_for_each(|(app, value)| {
        let install = install(app.clone(), value);
        install.encode(out).map_err(io::Error::other)
    })
}

/// Reads what [`put_each`] wrote off the front of `reader`, each as `of` takes
/// it: an app that has the default is not among them.
fn read_each<V: Default + PartialEq>(
    reader: &mut Reader<'_>,
    of: impl Fn(Install) -> Option<(AppName, V)>,
) -> Result<BTreeMap<AppName, V>, DecodeError> {
    let mut told: BTreeMap<AppName, V> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let (app, value) = of(Install::decode(reader)?).ok_or(DecodeError::Invalid)?;
        let last = told.last_key_value();
        if last.is_some_and(|(last, _)| *last >= app) || value == V::default() {
            return Err(DecodeError::Invalid);
        }
        let _new = told.insert(app, value);
    }
    Ok(told)
}

/// The bodies of the versions of `apps`, held.
fn holding(apps: &BTreeMap<AppName, Editions>) -> Held {
    Held::of(apps.values().flat_map(Editions::all))
}

/// What an app that the shard does not have yet writes first, as `body` says:
/// the newest format that it knows. What the app kept before it was removed,
/// if it was, may be in another.
fn begun(body: Body<'_>) -> Writing {
    let newest = formats(Language::Wasm, body).map(|formats| formats.newest());
    match newest {
        Ok(newest) if newest > Format::FIRST => Writing::FIRST.switched(newest),
        // Why it could not say, its calls say too.
        Ok(_) | Err(_) => Writing::FIRST,
    }
}

#[cfg(test)]
mod tests;
