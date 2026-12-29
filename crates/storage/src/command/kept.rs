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
pub(crate) mod bucket;
pub(crate) mod charge;
mod heard;
pub(crate) mod leaving;
pub(crate) mod modules;
pub(crate) mod receipts;
mod received;
pub(crate) mod setups;
pub(crate) mod timers;
pub(crate) mod usage;

use std::borrow::Cow;
use std::collections::btree_map::{BTreeMap, Entry};
use std::io::{self, Write};
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cow::Sharing;
use oleaph_graph::{EdgeIntents, Touched};

use self::charge::Charge;
use self::heard::Heard;
use self::leaving::Leaving;
use self::modules::{Library, Modules};
use self::receipts::Receipts;
use self::received::Received;
use self::setups::{Begun, Setups};
use self::timers::Timers;
use self::usage::{Spent, Usage};
use crate::across::Deadline;
use crate::command::body::{Access, Digest};
use crate::command::call::{Call, Kept};
use crate::command::install::{
    Allowance, AppName, Config, Curb, Debut, Destinations, Editions, Grants, Install, Revision,
    Searchable, Settings, Start, Writers,
};
use crate::command::outcall::cause::{Cause, Once};
use crate::command::outcall::journal::{Journal, Told};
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
    /// No app here is of a version that the space's records named only
    /// before this. The default on a Byzantine fault tolerant shard.
    revision: Revision,
    settings: Settings,
    /// The outcalls that await answers: a copy of the shard shares them.
    outbox: Sharing<OutcallId, Sent>,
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
    /// What the apps answered HTTP requests in this process.
    journal: Journal,
    /// Where it gets its apps' bodies from.
    library: Library,
}

impl Procedures {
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

    /// `call` as it runs here, with the body it runs if the shard keeps
    /// it: a call of an app runs the version installed, and carries no
    /// body of its own.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when it calls an app the shard has not
    /// installed, or a version of one it does not keep, [`Abort::Starting`]
    /// when it calls an app that is not set up yet, [`Abort::Misdigested`] when it calls an app and carries
    /// a body, [`Abort::Ungranted`] when it declares keys outside the
    /// app's area that the app is not granted, and [`Abort::Exhausted`]
    /// when the app burned the fuel its space gives it for the period.
    pub(crate) fn resolve(&self, call: &Call) -> Result<Kept, Abort> {
        if !self.are_where(call) {
            return Err(Abort::Uninstalled);
        }
        // An area keeps of what calls ran before the messages they took alone.
        let brought = call.cause();
        if self.area.is_some() && brought.is_some_and(|by| !matches!(by, Cause::Message(_))) {
            return Err(Abort::Unanswerable);
        }
        let digest = call.installed(|app| self.apps.get(app))?;
        let Some(app) = call.app_name() else {
            let carried = self.bodies.get(&digest).cloned();
            let kept = Kept::installed(carried, self.allowance(), digest);
            // It is granted nothing, and names keys as they are: so the
            // graph.
            return Ok(kept.reaching(Some(Access::Write)));
        };
        if self.awaits_setup(app) && !call.is_setup() {
            return Err(Abort::Starting);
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
        let kept = Kept::installed(self.library.body(digest), self.allowance(), digest);
        Ok(kept.reaching(grants.graph()).noted(self.journal.of(app)))
    }

    /// Whether `app` is installed and not set up yet.
    fn awaits_setup(&self, app: &AppName) -> bool {
        let installed = self.apps.get(app);
        installed.is_some_and(|editions| matches!(editions.start(), Start::Starting(_)))
    }

    /// What `app` answered HTTP requests in this process.
    pub(crate) fn told(&self, app: &AppName) -> Told {
        self.journal.told(app)
    }

    /// `call` as it runs on a shard of `held`: the call of an HTTP
    /// handler or a setup also reaches the keys its app's grants open that lie in
    /// `held`, see [`Call::opened`]. A grant's keys that lie partly on
    /// another shard stay out of reach, as the shared keys of any call
    /// that does not fit one shard do.
    pub(crate) fn opening<'call>(&self, call: &'call Call, held: &Spans) -> Cow<'call, Call> {
        let asks = (call.is_web() || call.is_setup()) && self.are_where(call);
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
    /// sets, if keys of its area are to say so ([`Procedures::timers`]).
    ///
    /// # Errors
    ///
    /// [`Abort::Ungranted`] when a call of an app writes a key outside
    /// its area that no grant lets it write, [`Abort::Full`] when it
    /// writes, or changes the graph, while its area stores more than its
    /// space lets it,
    /// [`Abort::Guarded`] when another call writes an app's area, and
    /// [`Abort::Unanswerable`] when a call of no app asks for outcalls or
    /// publishes, or one of an area for more than timers. Nothing changes then.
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
        if let Some(app) = by_app {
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
        let is_kept = match (by_app, &self.area) {
            (None, _) => asked.is_empty(),
            (Some(_), Some(_)) => asked.is_for_timers(),
            (Some(_), None) => true,
        };
        if !is_kept {
            return Err(Abort::Unanswerable);
        }
        let (outcalls, published) = asked.into_parts();
        let sent = by_app.into_iter().flat_map(|app| {
            let sent = outcalls.iter().cloned();
            sent.map(|outcall| Sent::new(app.clone(), outcall))
        });
        let timers = if self.area.is_some() {
            sent.collect()
        } else {
            let home = call.home();
            self.send((at, now), sent.map(|sent| (home.clone(), sent)));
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

    /// The timers that calls of the apps set, if they are an area's: its keys
    /// say so.
    pub(crate) fn timers(&self) -> Option<Timers<'_>> {
        self.area.as_ref().map(Timers::of)
    }

    /// Which messages calls of the apps took, if they are an area's: its keys
    /// say so.
    pub(crate) fn receipts(&self) -> Option<Receipts<'_>> {
        self.area.as_ref().map(Receipts::of)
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
    /// at the version of `digest` wrote may write `writes` and do `drawn` in
    /// the graph here.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when the app is not installed here,
    /// [`Abort::Starting`] when it is not set up yet,
    /// [`Abort::Reinstalled`] when it is at another version,
    /// [`Abort::Ungranted`] when `writes` holds a key outside its area
    /// that its grants do not open, or they do not let it do `drawn` in the
    /// graph, and [`Abort::Full`] or
    /// [`Abort::Exhausted`] when it spent more than its space lets it.
    pub(crate) fn written_by(
        &self,
        app: &AppName,
        digest: Digest,
        (writes, drawn): (&WriteBatch, &EdgeIntents),
    ) -> Result<(), Abort> {
        match self.apps.get(app) {
            None => Err(Abort::Uninstalled),
            Some(_) if self.awaits_setup(app) => Err(Abort::Starting),
            Some(installed) if installed.live() != digest => Err(Abort::Reinstalled),
            Some(_) if self.steps_out(app, writes) || self.draws_past(app, drawn) => {
                Err(Abort::Ungranted)
            }
            Some(_) => self.admits(app, writes),
        }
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

    /// What a call may use.
    pub(crate) const fn allowance(&self) -> Allowance {
        self.settings.allowance()
    }

    /// Where the shard's apps may call out to.
    pub(crate) const fn destinations(&self) -> &Destinations {
        self.settings.destinations()
    }

    /// Whether the shard's replicas index its values for search.
    pub(crate) const fn searchable(&self) -> Searchable {
        self.settings.searchable()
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
        self.install(install);
        let setup = self.setups.call(&app);
        let setup = match &self.area {
            Some(area) => setup.within(area.clone()),
            None => setup,
        };
        (Begun::new(app, before), setup)
    }

    /// The app that `begun` installed takes calls from now on, or it is as it
    /// was before where its setup came to `failed`.
    pub(crate) fn settle(&mut self, begun: Begun, failed: Option<&Abort>) {
        let (app, before) = begun.into_parts();
        let now = match failed {
            None => self.apps.remove(&app).map(|kept| kept.at(Start::Running)),
            Some(_) => before,
        };
        let _was = match now {
            Some(editions) => self.apps.insert(app, editions),
            None => self.apps.remove(&app),
        };
    }

    /// The app has the version of `digest`, as `debut` says: one that is not
    /// installed is not tried.
    fn takes(&mut self, app: AppName, digest: Digest, debut: Debut) {
        match (self.apps.entry(app), debut) {
            (Entry::Occupied(mut kept), _) => kept.get_mut().take(digest, debut),
            (Entry::Vacant(new), Debut::Live) => {
                let _new = new.insert(Editions::new(digest));
            }
            (Entry::Vacant(_), Debut::Trial) => {}
        }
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
        let _stood = self.curbs.remove(app);
        self.journal.forget(app);
    }

    /// Whether what `install` changes is here: the app it tries a version
    /// of, or the version it switches to. The apps to set up an app among are
    /// not when later records replaced them, which may not name its version
    /// any more.
    pub(crate) fn meets(&self, install: &Install) -> bool {
        match install {
            Install::Trial { app, .. } => self.apps.contains_key(app),
            Install::Switch { app, digest } => {
                let kept = self.apps.get(app);
                kept.is_some_and(|editions| editions.all().any(|held| held == *digest))
            }
            Install::Setup { revision, .. } => self.revision <= *revision,
            Install::App { .. }
            | Install::Removal(_)
            | Install::Erasure(_)
            | Install::Writers(_)
            | Install::Fuel(_)
            | Install::ReadFuel(_)
            | Install::Heap(_)
            | Install::Bodies(_)
            | Install::Destinations(_)
            | Install::Searchable(_)
            | Install::Grants { .. }
            | Install::Config { .. }
            | Install::Curb { .. }
            | Install::Limits { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_)
            | Install::Versions(_) => true,
            // Of other apps than these.
            Install::Within { .. } => false,
        }
    }

    /// Makes the change `install` says, if it [`meets`](Self::meets) what is
    /// here.
    pub(crate) fn install(&mut self, install: Install) {
        match install {
            Install::App { app, body } => {
                let digest = Digest::component(&body);
                modules::keep(digest, Arc::from(body));
                self.takes(app, digest, Debut::Live);
            }
            Install::Trial { app, body } => {
                let digest = Digest::component(&body);
                modules::keep(digest, Arc::from(body));
                self.takes(app, digest, Debut::Trial);
            }
            Install::Switch { app, digest } => {
                let kept = self.apps.get_mut(&app);
                let _kept = kept.is_some_and(|editions| editions.switch(digest));
            }
            Install::Versions(lineup) => {
                for app in lineup.replace(&mut self.apps, &mut self.revision) {
                    self.forgo(&app);
                }
                let live = self.apps.values().map(Editions::live);
                self.library.expect(live);
            }
            Install::Setup { app, editions, .. } => {
                self.library.expect([editions.live()]);
                let _was = self.apps.insert(app, editions);
            }
            Install::Removal(app) | Install::Erasure(app) => {
                let _was = self.apps.remove(&app);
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
            Install::Config { app, config } => self.setups.tell(app, config),
            Install::Grants { app, grants } if grants == Grants::NONE => {
                let _was = self.grants.remove(&app);
            }
            Install::Grants { app, grants } => {
                let _was = self.grants.insert(app, grants);
            }
            // The meta shard judges by an app's limits, and admits its
            // versions by the space's sizes; the ledger of a Byzantine
            // fault tolerant shard puts a body together: a shard takes no
            // notice.
            Install::Limits { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_)
            | Install::Within { .. } => {}
            setting @ (Install::Writers(_)
            | Install::Fuel(_)
            | Install::ReadFuel(_)
            | Install::Heap(_)
            | Install::Bodies(_)
            | Install::Destinations(_)
            | Install::Searchable(_)) => self.settings.set(setting),
        }
    }

    /// Keeps what was `sent`, the outcalls that a call applied at `at` on
    /// the shard's clock `now` asked for, until they are answered, each
    /// message stamped for its delivery with the key beside it: one the
    /// shard holds.
    fn send(
        &mut self,
        (at, now): (Version, Deadline),
        sent: impl IntoIterator<Item = (Vec<u8>, Sent)>,
    ) {
        for (index, (home, outcall)) in (0_u32..).zip(sent) {
            let stamped = outcall.stamped(&home, (at, index), now);
            let _new = self.outbox.insert(&OutcallId::new(at, index), stamped);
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
        let _awaited = self.outbox.remove(&id);
    }

    /// The outcall `id`, which awaits an answer that may come at `now`.
    ///
    /// # Errors
    ///
    /// [`Abort::Unawaited`] when the outbox does not hold it, and
    /// [`Abort::Early`] when it is a timer not due by `now`, which the
    /// outbox keeps.
    pub(crate) fn awaiting(&self, id: OutcallId, now: Deadline) -> Result<&Sent, Abort> {
        let sent = self.outbox.get(&id).ok_or(Abort::Unawaited)?;
        if sent.outcall().due().is_some_and(|due| now < due) {
            return Err(Abort::Early);
        }
        Ok(sent)
    }

    /// The outcalls awaiting answers, in the order they were asked for.
    pub(crate) fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.outbox.iter()
    }

    /// The outcall `id`, if it awaits an answer.
    pub(crate) fn awaited(&self, id: OutcallId) -> Option<&Sent> {
        self.outbox.get(&id)
    }

    /// What the half of a split from `at` on keeps: every body and app, all
    /// that this half does of the daemons it heard of,
    /// the outcalls whose handlers' first keys lie there, which this half
    /// then no longer awaits, and the bytes `held` its keys hold, which
    /// this half then no longer counts.
    pub(crate) fn split_off(&mut self, at: &[u8], held: Usage) -> Self {
        let leaves = |_, sent: &Sent| Call::handling(sent).home().as_slice() >= at;
        let moved = self.outbox.take(leaves);
        Self {
            outbox: moved.into_iter().collect(),
            received: self.received.split_off(at),
            usage: self.usage.split_off(held),
            journal: Journal::default(),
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
        // No call ran at `at`, so no outcall here has one of these ids.
        let sent = (0_u32..).zip(other.outbox.iter());
        self.outbox
            .extend(sent.map(|(index, (_, sent))| (OutcallId::new(at, index), sent.clone())));
        self.received.join(&other.received);
        self.heard.join(&other.heard);
        self.usage.join(&other.usage);
    }

    /// Whether an app awaits an answer, or remembers at `now` a message it
    /// took, by a handler whose first key is in `span`, or a daemon called an
    /// app that has keys there: nothing carries any of that to another shard.
    pub(crate) fn is_at_work_in(&self, span: &Span, now: Deadline) -> bool {
        let mut awaited = self.outbox.iter();
        awaited.any(|(_, sent)| span.contains(Call::handling(sent).home().as_slice()))
            || self.received.is_from(span, now)
            || self.heard.is_of(span)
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
        Ok(blake3::derive_key(FINGERPRINT, &encoded))
    }

    /// Counts a write of `key`, whose newest value was `before`, or none,
    /// and now is `after`.
    pub(crate) fn wrote(&mut self, key: &[u8], before: Option<&[u8]>, after: Option<&[u8]>) {
        self.usage.wrote(key, before, after);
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
        self.send((at, now), sent);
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
    /// name order, then their revision u64 and the settings, as [`Settings`] encodes them,
    /// `count u32 | (id | sent)*` in id order, `count u32 | grants*` in app
    /// name order, each as the [`Install::Grants`] that made it, then the
    /// messages taken, the daemons heard of and what each app spent, as
    /// [`Received`], [`Heard`] and [`Usage`] encode them, `count u32 | curb*` in
    /// app name order, each as the [`Install::Curb`] that made it, and what
    /// the setups are told, as [`Setups`] encodes it.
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
        let outbox = u32::try_from(self.outbox.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&outbox.to_le_bytes());
        for (id, sent) in self.outbox.iter() {
            id.encode(&mut buffer);
            sent.encode(&mut buffer).map_err(io::Error::other)?;
        }
        let granted = u32::try_from(self.grants.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&granted.to_le_bytes());
        for (app, grants) in &self.grants {
            let granting = Install::Grants {
                app: app.clone(),
                grants: grants.clone(),
            };
            granting.encode(&mut buffer).map_err(io::Error::other)?;
        }
        self.received.encode(&mut buffer)?;
        self.heard.encode(&mut buffer)?;
        self.usage.encode(&mut buffer)?;
        let curbed = u32::try_from(self.curbs.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&curbed.to_le_bytes());
        for (app, curb) in &self.curbs {
            let install = Install::Curb {
                app: app.clone(),
                curb: *curb,
            };
            install.encode(&mut buffer).map_err(io::Error::other)?;
        }
        self.setups.encode(&mut buffer)?;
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
        modules::expect(apps.values().map(Editions::live));
        let revision = Revision::new(reader.read()?);
        let settings = Settings::decode(reader)?;
        let mut outbox = Sharing::default();
        let mut newest: Option<OutcallId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = OutcallId::decode(reader)?;
            if newest.replace(id).is_some_and(|before| before >= id) {
                return Err(DecodeError::Invalid);
            }
            let _new = outbox.insert(&id, Sent::decode(reader)?);
        }
        let mut grants: BTreeMap<AppName, Grants> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let Install::Grants {
                app,
                grants: granted,
            } = Install::decode(reader)?
            else {
                return Err(DecodeError::Invalid);
            };
            let in_order = grants
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || granted == Grants::NONE {
                return Err(DecodeError::Invalid);
            }
            let _new = grants.insert(app, granted);
        }
        let received = Received::decode(reader)?;
        let heard = Heard::decode(reader)?;
        let usage = Usage::decode(reader)?;
        let mut curbs: BTreeMap<AppName, Curb> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let Install::Curb { app, curb } = Install::decode(reader)? else {
                return Err(DecodeError::Invalid);
            };
            let in_order = curbs
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || curb == Curb::Free {
                return Err(DecodeError::Invalid);
            }
            let _new = curbs.insert(app, curb);
        }
        let setups = Setups::decode(reader)?;
        Ok(Self {
            area: None,
            bodies,
            apps,
            revision,
            settings,
            outbox,
            grants,
            setups,
            received,
            heard,
            usage,
            curbs,
            journal: Journal::default(),
            library: Library::default(),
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

    /// Whether only the app that `key` is of writes it, or the shard: it lies
    /// in the area of one installed, or says what is, or that one is set up.
    pub(super) fn keeps(&self, key: &[u8]) -> bool {
        let known = self.area.as_ref().map_or(Some(key), |area| area.strip(key));
        known.is_some_and(|own| {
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

#[cfg(test)]
mod tests;
