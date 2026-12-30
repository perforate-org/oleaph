//! Versions of a shard's apps that CI jobs put, by the tokens of their
//! services, and machines by keys of their own: what
//! `specs/publish/publish.qnt` models.
//!
//! A controller registers a publisher of an app ([`Install::Enrolment`]). A
//! job of it then brings three things, one after the other ([`Delivery`]),
//! none of which anyone else signs:
//!
//! 1. Its token, with what it asks for. Every member checks the token by the
//!    ledger alone: with the key of the service that a quorum of them saw
//!    lately ([`Sightings`]), at the ledger's time. A token is taken once, and
//!    is a pass for [`LIFE`].
//! 2. The parts of the version that the shard lacks. The token is of the
//!    version's digest, and a pass takes no part that the version's list does
//!    not name.
//! 3. Word that all is there. The version is then put in place, if the
//!    publisher is one still and, for one that goes live, if the live version
//!    has changed as often as the job knew of.
//!
//! A version that runs from then on may keep the app's data in a newer format.
//! Only once every shard of the space runs it, its pass has each go on to that
//! ([`Delivery::Format`]), as a controller has for what it installs itself:
//! `specs/shapes` says why. Whoever brings the version sees to the order. One
//! that has a shard go on early gains nothing: calls between the shards wait
//! until the others run the version too.
//!
//! A version for a pull request goes to an app that stands in for the
//! publisher's ([`StandIns`]), with data of its own, and a token to close the
//! pull request removes that. These say nothing of the live version, so no
//! turn counts for them.
//!
//! The signature of a CI service falls to a quantum computer. So its jobs may
//! only put candidates, which a controller's signature makes live
//! ([`Install::Approval`]), and versions for pull requests, unless the shard's
//! charter takes callers of any algorithm.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_changes::{Author, History};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::Callers;
use oleaph_jobs::{
    Issuer, Origin, Publisher, PublisherId, Reach, Right, ServiceKey, Shown, Token, Vouched,
};
use oleaph_storage::{
    AppName, BucketName, Command, Deadline, Debut, Digest, FieldedState, Install, Lacked, Manifest,
};

use super::super::super::Disallowed;
use super::super::bodies::Bodies;
use super::Step;
use crate::committee::Committee;
use crate::view::Time;
use crate::wire::{put_count, read_count};

mod chronicle;
mod delivery;
mod sightings;
mod stand_ins;

use self::chronicle::Chronicle;
pub(crate) use self::chronicle::Putting;
pub use self::delivery::{Commission, Delivered, Delivery, Pass};
use self::delivery::{put_right, read_right, text};
pub use self::sightings::Sighting;
use self::sightings::Sightings;
use self::stand_ins::StandIns;

/// For how long a pass holds once its token was taken.
const LIFE: Duration = Duration::from_secs(900);
/// How many publishers the apps of a shard may have.
const MOST_PUBLISHERS: usize = 256;
/// How many passes may be out at once: the parts of all of them share the
/// room for parts of no body installed.
const MOST_PASSES: usize = 16;

/// How many nanoseconds a second has.
const SECOND: u64 = 1_000_000_000;

/// Who may put versions of an app of a shard without a controller's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    app: AppName,
    bucket: Option<BucketName>,
    publisher: Publisher,
}

impl Enrolled {
    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The bucket that the files of its versions go to, if they may have any.
    #[must_use]
    pub const fn bucket(&self) -> Option<&BucketName> {
        self.bucket.as_ref()
    }

    /// Who puts them.
    #[must_use]
    pub const fn publisher(&self) -> &Publisher {
        &self.publisher
    }
}

/// What a token that was taken lets arrive.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Awaited {
    publisher: PublisherId,
    right: Right,
    /// After how many changes of the live version it was meant to come.
    turn: u64,
    manifest: Manifest,
    /// Where it comes from.
    from: Origin,
    until: Time,
}

impl Awaited {
    /// How the version comes.
    const fn debut(&self) -> Debut {
        match self.right {
            Right::PullRequest(_) | Right::Live => Debut::Live,
            Right::Candidate | Right::Closing(_) | _ => Debut::Trial,
        }
    }
}

/// What the token of a commission lets its bringer do.
enum Let {
    /// Bring this.
    Version(Box<Awaited>),
    /// Have this app go, which stands in for another one.
    Closing(AppName),
}

/// The live version of an app, and how often it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Standing {
    live: Digest,
    turn: u64,
}

/// What a shard keeps to let jobs put versions of its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Publishing {
    publishers: BTreeMap<PublisherId, Enrolled>,
    sightings: Sightings,
    /// Until when each token that was taken could be brought again.
    taken: BTreeMap<Pass, Time>,
    passes: BTreeMap<Pass, Awaited>,
    standings: BTreeMap<AppName, Standing>,
    stand_ins: StandIns,
    chronicle: Chronicle,
}

impl Publishing {
    /// None.
    pub(crate) const fn new() -> Self {
        Self {
            publishers: BTreeMap::new(),
            sightings: Sightings::new(),
            taken: BTreeMap::new(),
            passes: BTreeMap::new(),
            standings: BTreeMap::new(),
            stand_ins: StandIns::new(),
            chronicle: Chronicle::new(),
        }
    }

    /// Takes over the publishers of `other`, whose shard's keys came here,
    /// its stand-ins, and which tokens that took.
    pub(crate) fn join(&mut self, other: &Self) {
        for (id, enrolled) in &other.publishers {
            let _kept = self
                .publishers
                .entry(*id)
                .or_insert_with(|| enrolled.clone());
        }
        for (pass, until) in &other.taken {
            let _kept = self.taken.entry(*pass).or_insert(*until);
        }
        let here = |app: &AppName| self.standings.contains_key(app);
        let there = |app: &AppName| other.standings.contains_key(app);
        self.stand_ins.join(&other.stand_ins, here, there);
        self.chronicle.join(&other.chronicle);
    }

    /// Forgets what holds no more at `now`.
    pub(crate) fn advance(&mut self, now: Time) {
        self.taken.retain(|_, until| *until > now);
        self.passes.retain(|_, pass| pass.until > now);
        let publishers = &self.publishers;
        let is_wanted = |url: &str| issuers(publishers).any(|issuer| issuer.url() == url);
        self.sightings.keep_while(now, is_wanted);
    }

    /// What the shard applies for `install` of a controller, whose callers
    /// may be `callers`: a publisher is taken in or dropped and changes
    /// nothing else, an approval is the switch it asks for, and any other is
    /// as it was. None is of a version of a stand-in.
    ///
    /// # Errors
    ///
    /// Why it is not taken. Nothing changed then.
    pub(crate) fn read(
        &mut self,
        install: Install,
        callers: Callers,
    ) -> Result<Command, Disallowed> {
        if let Install::App { app, .. }
        | Install::Trial { app, .. }
        | Install::Leaving { app, .. }
        | Install::Assembly { app, .. }
        | Install::Switch { app, .. }
        | Install::Approval { app, .. } = &install
        {
            self.is_own(app)?;
        }
        match install {
            Install::Enrolment {
                app,
                publisher: id,
                bucket,
                line,
            } => {
                let publisher = line.parse().map_err(Disallowed::new)?;
                let enrolled = Enrolled {
                    app,
                    bucket,
                    publisher,
                };
                self.enrol(PublisherId::new(id), enrolled, callers)?;
                Ok(Command::Tick)
            }
            Install::Dismissal(publisher) => {
                let publisher = PublisherId::new(publisher);
                let was = self.publishers.remove(&publisher);
                let _was = was.ok_or_else(|| Disallowed::new("no such publisher"))?;
                self.passes.retain(|_, pass| pass.publisher != publisher);
                Ok(Command::Tick)
            }
            Install::Approval { app, digest, turn } => {
                // It may be of later than this shard knows: a controller's
                // install that broke off reached other shards of the space
                // and not this one. They all count alike from here on.
                let now = self.turn(&app);
                if now > turn {
                    return Err(changed(&app, now, turn));
                }
                Ok(Command::Install(Install::Switch { app, digest }))
            }
            other @ (Install::App { .. } | _) => Ok(Command::Install(other)),
        }
    }

    /// Takes in the publisher `id`, which `enrolled` tells of.
    fn enrol(
        &mut self,
        id: PublisherId,
        enrolled: Enrolled,
        callers: Callers,
    ) -> Result<(), Disallowed> {
        let publisher = &enrolled.publisher;
        let asked = (publisher.reach(), publisher.issuer(), callers);
        if let (Reach::Live, Some(_), Callers::PostQuantum) = asked {
            return Err(Disallowed::new(
                "a quantum computer breaks the signatures of CI services: their jobs may put \
                 candidates here, and a controller makes them live",
            ));
        }
        if self.publishers.contains_key(&id) {
            return Err(Disallowed::new("the number is another publisher's"));
        }
        if self.publishers.len() >= MOST_PUBLISHERS {
            return Err(Disallowed::new(format_args!(
                "the apps of a shard have {MOST_PUBLISHERS} publishers at most"
            )));
        }
        let _none = self.publishers.insert(id, enrolled);
        Ok(())
    }

    /// Whether `app` stands in for another one.
    pub(crate) fn lends(&self, app: &AppName) -> bool {
        self.stand_ins.has(app)
    }

    /// Whether `app` stands in for none.
    fn is_own(&self, app: &AppName) -> Result<(), Disallowed> {
        if self.stand_ins.has(app) {
            return Err(Disallowed::new(format_args!(
                "{app} is the name of one for a pull request"
            )));
        }
        Ok(())
    }

    /// Whether a version of `name` may come at `now`, which is to stand in for
    /// `app`.
    fn has_room(&self, app: &AppName, name: &AppName, now: Time) -> Result<(), Disallowed> {
        let is_there = |other: &AppName| self.standings.contains_key(other);
        self.stand_ins.room((app, name), is_there, now)
    }

    /// The stand-ins that are to go at `now`, with what they keep.
    pub(crate) fn leaving(&self, now: Deadline) -> Vec<AppName> {
        let is_there = |app: &AppName| self.standings.contains_key(app);
        self.stand_ins.leaving(is_there, now)
    }

    /// The first moment there is one in [`Publishing::leaving`].
    pub(crate) fn leaves(&self) -> Option<Deadline> {
        let is_there = |app: &AppName| self.standings.contains_key(app);
        self.stand_ins.next(is_there)
    }

    /// Forgets the stand-in `name`, which went with all that it kept.
    pub(crate) fn forget(&mut self, name: &AppName) {
        self.stand_ins.forget(name);
    }

    /// Whether the live version of `app` changed `turn` times and no more.
    fn is_turn(&self, app: &AppName, turn: u64) -> Result<(), Disallowed> {
        let now = self.turn(app);
        if now == turn {
            return Ok(());
        }
        Err(changed(app, now, turn))
    }

    /// The publishers, by number.
    pub(crate) const fn publishers(&self) -> &BTreeMap<PublisherId, Enrolled> {
        &self.publishers
    }

    /// How often the live version of `app` has changed.
    pub(crate) fn turn(&self, app: &AppName) -> u64 {
        self.standings.get(app).map_or(0, |standing| standing.turn)
    }

    /// The newest changes of the versions of `app`.
    pub(crate) fn history(&self, app: &AppName) -> History {
        self.chronicle.of(app)
    }

    /// Tells that `by` had a version of `app` on its way take `steps` at `at`,
    /// one after the other.
    pub(crate) fn tell(
        &mut self,
        (app, steps): (&AppName, impl IntoIterator<Item = Step>),
        by: &Author,
        at: Time,
    ) {
        for step in steps {
            self.chronicle.tell((app, step), by.clone(), at);
        }
    }

    /// Counts the changes that made the versions that `kv` keeps, one for
    /// each app at most, or as a controller approved by `putting`, notes that,
    /// and forgets the apps that went, with their publishers.
    pub(crate) fn installed(&mut self, kv: &FieldedState, putting: Option<&Putting>) {
        self.chronicle.note(kv, putting);
        let mut standings = BTreeMap::new();
        for (app, kept) in kv.apps() {
            let live = kept.live();
            let counted = match self.standings.get(app) {
                Some(standing) if standing.live == live => standing.turn,
                Some(standing) => standing.turn.saturating_add(1),
                None => 1,
            };
            let approved = putting.and_then(|putting| putting.turn(app, live));
            let turn = approved.unwrap_or(counted);
            let _none = standings.insert(app.clone(), Standing { live, turn });
        }
        let before = std::mem::replace(&mut self.standings, standings);
        let now = &self.standings;
        // A publisher may be registered before its app's first version.
        let went = |app: &AppName| before.contains_key(app) && !now.contains_key(app);
        self.publishers.retain(|_, enrolled| !went(&enrolled.app));
        let publishers = &self.publishers;
        self.passes
            .retain(|_, pass| publishers.contains_key(&pass.publisher));
    }

    /// Takes in what `member` says it saw, as [`Sighting`] encodes it.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(crate) fn saw(
        &mut self,
        member: NodeId,
        sighting: &[u8],
        now: Time,
    ) -> Result<(), Disallowed> {
        let sighting =
            Sighting::decode(sighting).map_err(|_| Disallowed::new("not a key of a service"))?;
        if !issuers(&self.publishers).any(|issuer| issuer == sighting.issuer()) {
            return Err(Disallowed::new("no publisher is of that service"));
        }
        self.sightings.take(member, sighting, now)
    }

    /// The services whose keys the members are to look at.
    pub(crate) fn issuers(&self) -> Vec<Issuer> {
        let mut found: Vec<Issuer> = Vec::new();
        for issuer in issuers(&self.publishers) {
            if !found.contains(issuer) {
                found.push(issuer.clone());
            }
        }
        found
    }

    /// When `member` last said that it saw `key` of `issuer`.
    pub(crate) fn last_seen(
        &self,
        member: NodeId,
        issuer: &Issuer,
        key: &ServiceKey,
    ) -> Option<Time> {
        self.sightings.last(member, issuer, key)
    }

    /// Whether it would take in `delivery` at `now`, but for what the parts
    /// come to.
    ///
    /// # Errors
    ///
    /// Why not.
    pub(crate) fn awaits(
        &self,
        delivery: &Delivery,
        (committee, now): (&Committee, Time),
    ) -> Result<(), Disallowed> {
        match delivery {
            Delivery::Token(commission) => self.admitted(commission, committee, now).map(drop),
            Delivery::Part(pass, _) | Delivery::Trial(pass) | Delivery::Version(pass) => {
                self.awaited(*pass).map(drop)
            }
            Delivery::Format(pass) => self.running(*pass).map(drop),
        }
    }

    /// Takes in `delivery` at `now`, and tells what the shard applies for it,
    /// if it is one of the last of its steps: the version it puts in place, and
    /// what that does, or the format that its app goes on to. The parts go to
    /// `bodies`, which begins to make the body once it has them all.
    ///
    /// # Errors
    ///
    /// Why it is not taken. Nothing changed then, but that a part stays held
    /// which shows that all of them make no body.
    pub(in crate::replica::rules::apps) fn deliver(
        &mut self,
        bodies: &mut Bodies,
        delivery: Delivery,
        (committee, now): (&Committee, Time),
    ) -> Result<Option<(Command, Option<Putting>)>, Disallowed> {
        match delivery {
            Delivery::Token(commission) => {
                let (pass, lets, until) = self.admitted(&commission, committee, now)?;
                match lets {
                    Let::Version(awaited) => {
                        make_ready(bodies, &awaited.manifest, now)?;
                        let _none = self.passes.insert(pass, *awaited);
                    }
                    Let::Closing(name) => self.close(&name, now),
                }
                let _untaken = self.taken.insert(pass, until);
                Ok(None)
            }
            Delivery::Part(pass, packed) => {
                let awaited = self.awaited(pass)?;
                bodies.take_of(&awaited.manifest, packed, now)?;
                make_ready(bodies, &awaited.manifest, now)?;
                Ok(None)
            }
            Delivery::Trial(pass) => {
                let awaited = self.awaited(pass)?;
                self.put(bodies, (awaited, Debut::Trial), now).map(Some)
            }
            Delivery::Version(pass) => {
                let awaited = self.awaited(pass)?;
                let debut = awaited.debut();
                let put = self.put(bodies, (awaited, debut), now)?;
                if matches!(awaited.right, Right::PullRequest(_)) {
                    let app = self.app_for(awaited.publisher, awaited.right)?;
                    self.stand_ins.put(app, now);
                }
                if debut == Debut::Trial {
                    let _used = self.passes.remove(&pass);
                }
                Ok(Some(put))
            }
            Delivery::Format(pass) => {
                let (app, with) = self.running(pass)?;
                let _used = self.passes.remove(&pass);
                Ok(Some((
                    Command::Install(Install::Format { app, with }),
                    None,
                )))
            }
        }
    }

    /// What puts the version that `awaited` is of in place as `debut` says, and
    /// what that does.
    fn put(
        &self,
        bodies: &mut Bodies,
        (awaited, debut): (&Awaited, Debut),
        now: Time,
    ) -> Result<(Command, Option<Putting>), Disallowed> {
        let app = self.app_for(awaited.publisher, awaited.right)?;
        self.may_come(awaited, &app, now)?;
        let assembly = Install::Assembly {
            app,
            debut,
            manifest: awaited.manifest.clone(),
        };
        let by = Author::Publisher(awaited.publisher, awaited.from.clone());
        let putting = Putting::of(&assembly, by, now);
        let whole = bodies.read(Command::Install(assembly), now)?;
        Ok((whole, putting))
    }

    /// The app that runs the version of `pass` by now, and the digest of that.
    fn running(&self, pass: Pass) -> Result<(AppName, Digest), Disallowed> {
        let awaited = self.awaited(pass)?;
        let app = self.app_for(awaited.publisher, awaited.right)?;
        let version = awaited.manifest.body();
        if awaited.debut() == Debut::Trial || !self.runs(&app, version) {
            return Err(Disallowed::new(format_args!(
                "{app} does not run the version"
            )));
        }
        Ok((app, version))
    }

    /// Whether `version` is the live one of `app`.
    fn runs(&self, app: &AppName, version: Digest) -> bool {
        let standing = self.standings.get(app);
        standing.is_some_and(|standing| standing.live == version)
    }

    fn awaited(&self, pass: Pass) -> Result<&Awaited, Disallowed> {
        let awaited = self.passes.get(&pass);
        awaited.ok_or_else(|| Disallowed::new("no pass, or one that holds no more"))
    }

    /// Has `name`, if it stands in for another one, go at `now`, and none of
    /// its versions that are on their way come after that.
    fn close(&mut self, name: &AppName, now: Time) {
        self.stand_ins.close(name, now);
        let mut passes = std::mem::take(&mut self.passes);
        passes.retain(|_, pass| {
            let app = self.app_for(pass.publisher, pass.right);
            app.is_ok_and(|app| app != *name)
        });
        self.passes = passes;
    }

    /// That the version of `app` that `awaited` is of may come at `now`.
    fn may_come(&self, awaited: &Awaited, app: &AppName, now: Time) -> Result<(), Disallowed> {
        match awaited.right {
            Right::PullRequest(_) => {
                // Its pass is one still once it runs.
                if self.runs(app, awaited.manifest.body()) {
                    return Err(Disallowed::new(format_args!(
                        "{app} runs the version already"
                    )));
                }
                self.has_room(&self.enrolled(awaited.publisher)?.app, app, now)
            }
            Right::Live => {
                self.is_own(app)?;
                self.is_turn(app, awaited.turn)
            }
            Right::Candidate | Right::Closing(_) | _ => {
                self.is_own(app)?;
                if !self.standings.contains_key(app) {
                    return Err(Disallowed::new(
                        "a candidate is of an app that has a live version",
                    ));
                }
                Ok(())
            }
        }
    }

    /// The app that `publisher` does something to by `right`: its own, or the
    /// one that stands in for that.
    fn app_for(&self, publisher: PublisherId, right: Right) -> Result<AppName, Disallowed> {
        let app = &self.enrolled(publisher)?.app;
        let (Right::PullRequest(number) | Right::Closing(number)) = right else {
            return Ok(app.clone());
        };
        app.stand_in(number)
            .ok_or_else(|| Disallowed::new("the app's name is too long for one of a pull request"))
    }

    fn enrolled(&self, publisher: PublisherId) -> Result<&Enrolled, Disallowed> {
        let enrolled = self.publishers.get(&publisher);
        enrolled.ok_or_else(|| Disallowed::new("no such publisher"))
    }

    /// The pass that the token of `commission` is, what it lets its bringer do,
    /// and until when the token could be brought again.
    fn admitted(
        &self,
        commission: &Commission,
        committee: &Committee,
        now: Time,
    ) -> Result<(Pass, Let, Time), Disallowed> {
        let ask = commission.ask();
        let enrolled = self.enrolled(ask.publisher())?;
        let publisher = &enrolled.publisher;
        let vouched = self.vouched(publisher, commission, committee, now)?;
        let admitted = publisher.admits(&vouched, ask.right());
        admitted.map_err(Disallowed::new)?;
        if vouched.audience() != ask.audience() {
            return Err(another());
        }
        if !vouched.holds_at(seconds(now)) {
            return Err(Disallowed::new("the token does not hold now"));
        }
        let pass = Pass::new(vouched.fingerprint());
        if self.taken.contains_key(&pass) {
            return Err(Disallowed::new("the token was taken before"));
        }
        let app = self.app_for(ask.publisher(), ask.right())?;
        let lets = match (ask.right(), commission.manifest()) {
            (Right::Closing(_), None) => Let::Closing(app),
            (Right::Closing(_), Some(_)) | (_, None) => return Err(another()),
            (right, Some(manifest)) => {
                if manifest.body().bytes() != ask.contents().body() {
                    return Err(another());
                }
                if self.passes.len() >= MOST_PASSES {
                    return Err(Disallowed::new(format_args!(
                        "{MOST_PASSES} versions are on their way, as many as may be"
                    )));
                }
                if matches!(right, Right::PullRequest(_)) {
                    self.has_room(&enrolled.app, &app, now)?;
                }
                Let::Version(Box::new(Awaited {
                    publisher: ask.publisher(),
                    right,
                    turn: ask.turn(),
                    manifest: manifest.clone(),
                    from: Origin::of(&vouched),
                    until: now.after(LIFE),
                }))
            }
        };
        let until = Time::new(vouched.until().saturating_mul(SECOND));
        Ok((pass, lets, until))
    }

    /// What the token of `commission` says of whoever brings it, by the key that
    /// `publisher` answers for.
    fn vouched(
        &self,
        publisher: &Publisher,
        commission: &Commission,
        committee: &Committee,
        now: Time,
    ) -> Result<Vouched, Disallowed> {
        let (token, own) = commission.token();
        let token = Token::read(token).map_err(Disallowed::new)?;
        let Some(issuer) = publisher.issuer() else {
            let own = own.ok_or_else(|| Disallowed::new("the machine's key was not shown"))?;
            let believed = publisher.believes(&token, Shown::Own(own));
            return believed.map_err(Disallowed::new);
        };
        let key = self.sightings.key((issuer, token.key_id()), committee, now);
        let key =
            key.ok_or_else(|| Disallowed::new("too few members saw the service's key lately"))?;
        let believed = publisher.believes(&token, Shown::Service(&key));
        believed.map_err(Disallowed::new)
    }

    /// Which parts of the version of `pass` its bringer is to send, as
    /// [`Bodies::lacked`] tells; none if there is no such pass.
    pub(in crate::replica::rules::apps) fn lacked(
        &self,
        bodies: &Bodies,
        pass: Pass,
    ) -> Option<Vec<Lacked>> {
        let awaited = self.passes.get(&pass)?;
        let app = self.app_for(awaited.publisher, awaited.right).ok()?;
        // The first version of a stand-in is much like the app's own.
        let whose = &self.publishers.get(&awaited.publisher)?.app;
        let installed = self.standings.get(&app);
        let installed = installed.or_else(|| self.standings.get(whose));
        let live = installed.map(|standing| standing.live);
        Some(bodies.lacked(awaited.manifest.parts(), live))
    }

    /// Writes the publishers, what the members saw, the tokens taken, the
    /// passes, the standings, the stand-ins and the history, each as a count
    /// and as many entries.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.publishers.len())?;
        for (id, enrolled) in &self.publishers {
            out.extend_from_slice(id.as_bytes());
            put_bytes(out, enrolled.app.as_str().as_bytes())?;
            let bucket = enrolled.bucket.as_ref();
            put_bytes(out, bucket.map_or(&[][..], BucketName::as_bytes))?;
            put_bytes(out, enrolled.publisher.to_string().as_bytes())?;
        }
        self.sightings.encode(out)?;
        put_count(out, self.taken.len())?;
        for (pass, until) in &self.taken {
            out.extend_from_slice(pass.as_bytes());
            out.extend_from_slice(&until.get().to_le_bytes());
        }
        put_count(out, self.passes.len())?;
        for (pass, awaited) in &self.passes {
            out.extend_from_slice(pass.as_bytes());
            out.extend_from_slice(awaited.publisher.as_bytes());
            put_right(out, awaited.right)?;
            out.extend_from_slice(&awaited.turn.to_le_bytes());
            awaited.manifest.encode(out).map_err(io::Error::other)?;
            put_bytes(out, awaited.from.to_string().as_bytes())?;
            out.extend_from_slice(&awaited.until.get().to_le_bytes());
        }
        put_count(out, self.standings.len())?;
        for (app, standing) in &self.standings {
            put_bytes(out, app.as_str().as_bytes())?;
            standing.live.encode(out);
            out.extend_from_slice(&standing.turn.to_le_bytes());
        }
        self.stand_ins.encode(out)?;
        self.chronicle.encode(out)
    }

    /// Reads what [`Publishing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not as [`Publishing::encode`] puts it.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            publishers: in_order(reader, |reader| {
                let id = PublisherId::new(reader.read()?);
                let app = app(reader)?;
                let bucket = match text(reader)? {
                    "" => None,
                    name => Some(name.parse().map_err(|_| DecodeError::Invalid)?),
                };
                let publisher = text(reader)?.parse().map_err(|_| DecodeError::Invalid)?;
                let enrolled = Enrolled {
                    app,
                    bucket,
                    publisher,
                };
                Ok((id, enrolled))
            })?,
            sightings: Sightings::decode(reader)?,
            taken: in_order(reader, |reader| {
                Ok((Pass::new(reader.read()?), Time::new(reader.read()?)))
            })?,
            passes: in_order(reader, |reader| {
                let pass = Pass::new(reader.read()?);
                let awaited = Awaited {
                    publisher: PublisherId::new(reader.read()?),
                    right: read_right(reader)?,
                    turn: reader.read()?,
                    manifest: Manifest::decode(reader)?,
                    from: text(reader)?.parse().map_err(|_| DecodeError::Invalid)?,
                    until: Time::new(reader.read()?),
                };
                Ok((pass, awaited))
            })?,
            standings: in_order(reader, |reader| {
                let app = app(reader)?;
                let live = Digest::decode(reader)?;
                let turn = reader.read()?;
                Ok((app, Standing { live, turn }))
            })?,
            stand_ins: StandIns::decode(reader)?,
            chronicle: Chronicle::decode(reader)?,
        })
    }
}

/// Has `bodies` begin to make the body of `manifest`, if it has all its
/// parts.
fn make_ready(bodies: &mut Bodies, manifest: &Manifest, now: Time) -> Result<(), Disallowed> {
    if bodies.lacked(manifest.parts(), None).is_empty() {
        let preparation = Install::Preparation(manifest.clone());
        let _tick = bodies.read(Command::Install(preparation), now)?;
    }
    Ok(())
}

/// The services of `publishers`, one as often as it has some.
fn issuers(publishers: &BTreeMap<PublisherId, Enrolled>) -> impl Iterator<Item = &Issuer> {
    let publishers = publishers.values();
    publishers.filter_map(|enrolled| enrolled.publisher.issuer())
}

/// Why nothing comes of a token that is brought for what it does not say.
fn another() -> Disallowed {
    Disallowed::new("the token is for something else")
}

/// Why nothing comes of what is for after `turn` changes of the live version
/// of `app`, which has changed `now` times.
fn changed(app: &AppName, now: u64, turn: u64) -> Disallowed {
    Disallowed::new(format_args!(
        "the live version of {app} has changed {now} times, and this is for after {turn}"
    ))
}

/// The seconds since 1970 of `now`.
const fn seconds(now: Time) -> u64 {
    now.get().div_euclid(SECOND)
}

/// Reads the name of an app, length prefixed.
fn app(reader: &mut Reader<'_>) -> Result<AppName, DecodeError> {
    text(reader)?.parse().map_err(|_| DecodeError::Invalid)
}

/// Reads a count and as many entries, each past the one before.
fn in_order<K: Ord, V>(
    reader: &mut Reader<'_>,
    mut entry: impl FnMut(&mut Reader<'_>) -> Result<(K, V), DecodeError>,
) -> Result<BTreeMap<K, V>, DecodeError> {
    let mut entries = BTreeMap::new();
    for _ in 0..read_count(reader)? {
        let (key, value) = entry(reader)?;
        if entries
            .last_key_value()
            .is_some_and(|(last, _)| *last >= key)
        {
            return Err(DecodeError::Invalid);
        }
        let _none = entries.insert(key, value);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
