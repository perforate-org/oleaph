//! Changing what a space installs, as one of its controllers or as a CI job.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

use oleaph_bft::Roster;
use oleaph_client::{Client, Controller, Direct, Error, Shards as _};
use oleaph_crypto::KeyPurpose;
use oleaph_deploy::{
    Bucket, Built, Contents, Deployed, Destination, Families, FileName, Files, Version,
};
use oleaph_jobs::{Machine, PublisherId, Reach, Right, Work};
use oleaph_join::resolve;
use oleaph_join::secret::SecretFile;
use oleaph_link::{Publishing, Roll};
use oleaph_makings::Makings;
use oleaph_meta::{Assurance, Enrolling, Enrolment, Outside, Progress, Publishers, SpaceName};
use oleaph_net::{Quic, Wall};
use oleaph_objects::{Catalog, Keys, ObjectKey, Refused};
use oleaph_publish::{Pass, Running, Spread};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Abort, AppName, Barred, Config, Debut, Digest, Edition, Editions, Install, Pauses,
};

use crate::NodeError;
use crate::args::installation::{Inquiry, Steer, Untold};
use crate::args::project::deploying::{Deploying, Deployment, Going, Way};
use crate::args::project::job::{Doing, Job};
use crate::args::project::keyed::Checkout;
use crate::args::{Installing, Joining};
use crate::chores::KEPT_EVERY;
use crate::chores::install::asked::publishers;
use crate::chores::install::versions::{listed, naming, now, steered};
use crate::chores::install::{Unrecorded, enlisted, paused, recordable, recounted, told};

use super::publishing;
use checkout::Untraced;

pub mod checkout;
mod committee;
pub mod dated;
pub mod following;
pub mod linking;
pub mod radicle;

use self::committee::Committee;

/// The settings of a project, in the folder that a command is run in.
pub(crate) const SETTINGS: &str = "oleaph.toml";

/// How long an app is waited for that is installed for the first time: the
/// node that sets it up looks for it every [`KEPT_EVERY`], and compiles it.
const BEGINS_WITHIN: Duration = Duration::from_secs(60);
/// How long the shards are waited for that are to run another version: they look
/// for it every [`KEPT_EVERY`], and compile it.
const SWITCHES_WITHIN: Duration = Duration::from_secs(60);
/// How often either is asked for meanwhile.
const ASKED_EVERY: Duration = Duration::from_millis(500);

/// A space whose cluster a controller joined.
#[derive(Debug)]
pub(super) struct Joined<'a> {
    /// It is what the client asks by, and closes once dropped.
    endpoint: oleaph_net::Endpoint,
    client: Client<Quic, Wall>,
    name: &'a SpaceName,
    id: SpaceId,
}

impl<'a> Joined<'a> {
    pub(super) async fn to(joining: &'a Joining) -> Result<Self, NodeError> {
        let (endpoint, client) = joining.entry().join().await?;
        let name = joining.space();
        let id = resolve(&client, name).await?;
        Ok(Self {
            endpoint,
            client,
            name,
            id,
        })
    }

    /// Has it install `install`, and says so: each shard of a BFT one is told,
    /// and the meta shard of a CFT one records it.
    async fn install(&self, install: Install) -> Result<String, NodeError> {
        if let Some((_, body, _)) = install.version() {
            // Its members compile it, and say whether it runs.
            crate::weigh_app(body)?;
        }
        let named = naming(&install, "");
        let given = install.version().filter(|(_, _, debut)| debut.is_live());
        let begun = given.map(|(app, _, _)| app.clone());
        if self.client.assurance(self.id) == Some(Assurance::Cft) {
            let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
            let install = recordable(self.name, install)?;
            let recorded = Outside::new(&nodes, &ask)
                .install(self.name.clone(), install)
                .await?;
            let told = format!("{}{named}", told(self.name, recorded)?);
            if let Some(app) = begun {
                self.begun(&app).await?;
            }
            return Ok(told);
        }
        let controller = Controller::new(&self.client);
        match install {
            Install::Switch { app, digest } => controller.approve(self.id, app, digest).await?,
            other @ (Install::App { .. } | _) => controller.install(self.id, &other).await?,
        }
        Ok(format!("ok: {}'s shards installed it{named}", self.name))
    }

    /// Waits until `app`, which a CFT space was just told to install, is set
    /// up, if it is there for the first time.
    async fn begun(&self, app: &AppName) -> Result<(), NodeError> {
        let progress = tokio::time::timeout(BEGINS_WITHIN, self.settled(app))
            .await
            .map_err(|_late| Untold::Unbegun(app.clone()))??;
        // Another controller may have removed it since: that is no failure.
        if let Progress::Failed(reason) = progress {
            return Err(Untold::Unstarted(app.clone(), reason).into());
        }
        Ok(())
    }

    /// How far `app` of a CFT space came once it is no longer being set up.
    async fn settled(&self, app: &AppName) -> Result<Progress, NodeError> {
        let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
        let meta = Outside::new(&nodes, &ask);
        loop {
            let progress = meta.progress(self.name.clone(), app.clone()).await?;
            if progress != Progress::Starting {
                return Ok(progress);
            }
            tokio::time::sleep(ASKED_EVERY).await;
        }
    }

    /// What the versions of a branch come to there, unless told: the shards of
    /// a BFT one make none live that only a CI service's signature is for.
    fn usual(&self) -> Publishing {
        match self.client.assurance(self.id) {
            Some(Assurance::Bft) => Publishing::Candidate,
            Some(Assurance::Cft | _) | None => Publishing::Live,
        }
    }

    /// Asks or changes who puts versions of the apps of a BFT one, which its
    /// shards keep.
    async fn enrol_there(&self, enrolling: Enrolling) -> Result<Publishers, NodeError> {
        let controller = Controller::new(&self.client);
        match enrolling {
            Enrolling::Add(id, enrolment) => {
                let publisher = enrolment.publisher();
                let live = match (publisher.reach(), publisher.issuer()) {
                    (Reach::Live, Some(_)) => Some(Unrecorded::Forgeable(self.name.clone())),
                    _ => None,
                };
                let install = Install::Enrolment {
                    app: enrolment.app().clone(),
                    publisher: *id.as_bytes(),
                    bucket: enrolment.bucket().cloned(),
                    line: publisher.to_string().into(),
                };
                let ended = controller.install(self.id, &install).await;
                match (ended, live) {
                    (Err(Error::Refused(Abort::Barred(Barred::Unallowed))), live) => {
                        let why = self.crowded(&controller, (id, &enrolment)).await?;
                        let refused = || Error::Refused(Abort::Barred(Barred::Unallowed));
                        return Err(why.or(live).map_or_else(|| refused().into(), Into::into));
                    }
                    (ended, _) => ended?,
                }
            }
            Enrolling::Remove(id) => {
                let install = Install::Dismissal(*id.as_bytes());
                controller.install(self.id, &install).await?;
            }
            Enrolling::List | _ => {}
        }
        let publishers = controller.publishers(self.id, None).await?.into_iter();
        let publishers = publishers.map(|(id, standing)| (id, standing.enrolment().clone()));
        Ok(Publishers::of(publishers))
    }

    /// Why the space does not take the publisher `id`, if that is as it shares its
    /// shard.
    async fn crowded(
        &self,
        controller: &Controller<'_, Client<Quic, Wall>>,
        (id, enrolment): (PublisherId, &Enrolment),
    ) -> Result<Option<Unrecorded>, NodeError> {
        if controller.shared(self.id).await?.is_none() {
            return Ok(None);
        }
        let there = controller.publishers(self.id, None).await?.into_iter();
        let then: BTreeSet<_> = there.map(|(there, _)| there).chain([id]).collect();
        let one = (enrolment.publisher(), enrolment.bucket());
        let why = Roster::admits(then.len(), one).err();
        Ok(why.map(|why| Unrecorded::Crowded(self.name.clone(), why.to_string())))
    }

    /// Tells which versions `app` was given, when, and by whom.
    async fn history(&self, app: AppName) -> Result<String, NodeError> {
        if self.client.assurance(self.id) == Some(Assurance::Bft) {
            let told = Controller::new(&self.client).history(self.id, &app).await?;
            return Ok(recounted(&app, &told));
        }
        let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
        let told = Outside::new(&nodes, &ask)
            .history(self.name.clone(), app.clone())
            .await?;
        let history = told.ok_or_else(|| Unrecorded::Uncontrolled(self.name.clone()))?;
        Ok(recounted(&app, &history))
    }

    /// Asks what `steer` says of the version of `app` that is on its way.
    async fn steer(&self, app: &AppName, steer: Steer) -> Result<String, NodeError> {
        if self.client.assurance(self.id) != Some(Assurance::Cft) {
            return Committee::new(&self.client, (self.name, self.id), app)
                .steer(steer)
                .await;
        }
        let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
        let meta = Outside::new(&nodes, &ask);
        let send = async |steering| {
            let asked = meta.steer(self.name.clone(), app.clone(), steering);
            asked.await.map_err(NodeError::from)
        };
        Box::pin(steered((self.name, app), steer, send)).await
    }

    /// Tells how far `app` is with the data it keeps.
    async fn migrations(&self, app: AppName) -> Result<String, NodeError> {
        if self.client.assurance(self.id) != Some(Assurance::Cft) {
            // Its shards tell themselves, as no meta shard follows them.
            let kept = Controller::new(&self.client).kept(self.id, &app).await?;
            if kept.is_empty() {
                return Err(Untold::Uninstalled(app).into());
            }
            let lines = kept
                .iter()
                .map(|(shard, _, left)| format!("{shard} {left}"));
            return Ok(lines.collect::<Vec<_>>().join("\n"));
        }
        let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
        let found = Outside::new(&nodes, &ask)
            .migration(self.name.clone(), app.clone())
            .await?;
        Ok(found.ok_or(Untold::Uninstalled(app))?.to_string())
    }

    /// Its buckets, which whoever joined writes as any key.
    const fn catalog(&self) -> Catalog<Keys<'_, Client<Quic, Wall>>> {
        // What a bucket lacks is sent: it has to tell of all it has now.
        Catalog::new(Keys::current(&self.client, self.id))
    }

    /// The versions of `app` that it keeps, if it installed it: as the
    /// registry tells of a CFT one, and the shards of a BFT one.
    async fn editions(&self, app: &AppName) -> Result<Option<Editions>, NodeError> {
        if self.client.assurance(self.id) == Some(Assurance::Cft) {
            let installed = self.client.installed(self.id, app);
            return Ok(installed.map(|(kept, _)| kept));
        }
        match Controller::new(&self.client).versions(self.id, app).await {
            Ok(kept) => Ok(Some(kept)),
            Err(Error::Refused(Abort::Uninstalled)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// What the live version of `app` says it was built with and from, if it does.
    async fn makings(&self, app: &AppName) -> Result<Option<Makings>, NodeError> {
        let found = tokio::time::timeout(SWITCHES_WITHIN, self.running(app));
        let running = found
            .await
            .map_err(|_late| Untold::Unswitched(app.clone()))??;
        Ok(running.and_then(Running::into_makings))
    }

    /// The version of `app` that the shards run, once it is the one that is to be
    /// live: they run the one before for some seconds after another was recorded.
    async fn running(&self, app: &AppName) -> Result<Option<Running>, NodeError> {
        loop {
            let running = publishing::running(&self.client, self.id, app).await?;
            let Some(digest) = running.as_ref().map(Running::digest) else {
                return Ok(None);
            };
            let wanted = self.editions(app).await?.map(|kept| kept.live());
            if wanted == Some(digest) {
                return Ok(running);
            }
            tokio::time::sleep(ASKED_EVERY).await;
            // What is wanted may be what this client does not know of yet.
            let _shards = self.client.refresh_of(self.id).await;
        }
    }

    /// What nobody may ask `app` for a while: as the registry tells of a CFT
    /// one, and the shards of a BFT one.
    async fn pauses(&self, app: &AppName) -> Result<Pauses, NodeError> {
        if self.client.assurance(self.id) == Some(Assurance::Cft) {
            let installed = self.client.installed(self.id, app);
            let _kept = installed.ok_or_else(|| Untold::Uninstalled(app.clone()))?;
            return Ok(self.client.paused(self.id, app));
        }
        let shown = app.clone().into();
        match Direct::new(&self.client).face(self.id, &shown).await {
            Ok((_, faced)) => Ok(faced.pauses().clone()),
            Err(Error::Refused(Abort::Uninstalled)) => Err(Untold::Uninstalled(app.clone()).into()),
            Err(error) => Err(error.into()),
        }
    }
}

impl Roll for Joined<'_> {
    type Error = NodeError;

    async fn enrol(&self, enrolling: Enrolling) -> Result<Publishers, NodeError> {
        if self.client.assurance(self.id) == Some(Assurance::Bft) {
            return self.enrol_there(enrolling).await;
        }
        let (nodes, ask) = (self.client.peers(), self.endpoint.transport());
        let ask = Outside::new(&nodes, &ask);
        let enrolled = ask.enrol(self.name.clone(), enrolling).await?;
        Ok(enlisted(self.name, enrolled)?)
    }
}

/// Has a space install what `installing` names, as one of its
/// controllers, and says so.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such space,
/// the file of an app cannot be read or holds none, or a shard refuses
/// it, as one does whose terms name this client no controller, or the
/// meta shard records it not.
pub async fn install(installing: Installing) -> Result<String, NodeError> {
    let (joining, inquiry) = installing.into_parts();
    let joined = Joined::to(&joining).await?;
    let installation = match inquiry {
        Inquiry::Change(installation) => installation,
        Inquiry::Versions(app) => {
            let kept = joined.editions(&app).await?;
            return Ok(listed(&kept.ok_or(Untold::Uninstalled(app))?));
        }
        Inquiry::History(app) => return joined.history(app).await,
        Inquiry::Rollout(app, steer) => return joined.steer(&app, steer).await,
        Inquiry::Migrations(app) => return joined.migrations(app).await,
        Inquiry::Pauses(app) => {
            let pauses = joined.pauses(&app).await?;
            return Ok(paused(&app, &pauses, now()));
        }
        Inquiry::Publishers(publishing) => {
            return publishers(&joined, joined.name, publishing).await;
        }
    };
    let kept = match installation.turns() {
        Some(app) => joined.editions(app).await?,
        None => None,
    };
    joined.install(installation.read(kept.as_ref())?).await
}

/// Puts the app that `deploying` names in place with its files, as one of the
/// space's controllers or as a CI job, and says what it did.
///
/// # Errors
///
/// Those of [`install`], when the project's settings cannot be told or do not
/// name the app that the command says no place for, when the folder is not one that a build left or its
/// bucket does not take the files, and when a job has no token or the node
/// refuses it.
pub async fn deploy(deploying: Deploying) -> Result<String, NodeError> {
    put(&deploying.settle(Path::new(SETTINGS))?, &checkout::Here).await
}

/// Does what `deployment` says with what was built of `code`.
async fn put<C>(deployment: &Deployment, code: &C) -> Result<String, NodeError>
where
    C: Checkout<Error = Untraced> + Sync,
{
    let (joining, going) = match deployment.way() {
        Way::Joining(joining, going) => (joining, going),
        Way::Job(job) => return ask(job, deployment, code).await,
    };
    let built = Built::open(deployment.folder())?;
    let app = deployment.app();
    let joined = Joined::to(joining).await?;
    if let Some(go) = dated::go_of(&built, deployment.older())? {
        let live = joined.makings(app).await?;
        dated::check(go, live.as_ref()).await?;
    }
    let before = joined.editions(app).await?;
    let (debut, plan) = match going {
        Going::Tried if before.is_none() => {
            return Err(Untold::Uninstalled(app.clone()).into());
        }
        Going::Tried => (Debut::Trial, None),
        Going::Live(Spread::Gradually(plan)) => {
            // The first version has none before it that the others could get.
            let plan = before.is_some().then_some(plan);
            (plan.map_or(Debut::Live, |_| Debut::Trial), plan)
        }
        Going::Live(Spread::Leaving(format)) => (Debut::Leaving(*format), None),
        Going::Live(Spread::AtOnce | _) => (Debut::Live, None),
    };
    let bucket = built.bucket(joined.catalog()).await?;
    let to = Here {
        joined: &joined,
        before,
        bucket,
        setup: deployment.setup(),
    };
    let deployed = oleaph_deploy::deploy(&built, &to, (app, debut)).await?;
    let Some(plan) = plan else {
        return Ok(said(&deployed, &came(&deployed, (app, debut), joined.name)));
    };
    let begun = Steer::Begin(deployed.edition, plan.clone());
    let begun = joined.steer(app, begun).await?;
    Ok(said(&deployed, &begun))
}

/// Does what `job` asks a node for, or tells the audience of the token that it
/// needs for that.
async fn ask<C>(job: &Job, deployment: &Deployment, code: &C) -> Result<String, NodeError>
where
    C: Checkout<Error = Untraced> + Sync,
{
    let (courier, space) = job.courier()?;
    let (app, right) = (deployment.app(), job.right());
    let given = || Pass::told(|name| std::env::var(name).ok()).ok_or(NodeError::Passless);
    if job.doing() == Doing::Recalling {
        return Ok(dated::told(&courier.live().await?, deployment.updates()));
    }
    let machine = deployment.machine();
    let pass = || {
        machine.map_or_else(given, |machine| {
            signing(machine.dir(), machine.work(right, code)?)
        })
    };
    if let Right::Closing(number) = right {
        if job.doing() == Doing::Telling {
            return Ok(courier.ask_to_close(number).audience());
        }
        courier.close(number, pass()?).await?;
        return Ok(format!(
            "ok: {space} removes {app}'s app for pull request {number}"
        ));
    }
    let built = Built::open(deployment.folder())?;
    // One for a pull request is beside the live one, for those who look at it.
    let go = dated::go_of(&built, deployment.older())?;
    if let Some(go) = go.filter(|_| !matches!(right, Right::PullRequest(_))) {
        dated::check(go, courier.live().await?.into_makings().as_ref()).await?;
    }
    if job.doing() == Doing::Telling {
        return Ok(courier.ask(&built, app, job.wanted()).await?.audience());
    }
    if job.again() {
        // Else one that waits for a controller would be put there each day, and so would one
        // that failed the people who got it first.
        let edition = Edition::of(built.digest()?);
        if courier.live().await?.keeps(edition) {
            return Ok(format!(
                "ok: {space} has version {edition} of {app} already"
            ));
        }
    }
    let deployed = courier.put(&built, (app, job.wanted()), pass()?).await?;
    if let Some(begun) = job.began(deployed.edition, app) {
        return Ok(said(&deployed, &begun));
    }
    let (app, debut) = match right {
        Right::PullRequest(number) => (app.stand_in(number), Debut::Live),
        Right::Candidate => (None, Debut::Trial),
        Right::Live | Right::Closing(_) | _ => (None, Debut::Live),
    };
    let app = app.as_ref().unwrap_or_else(|| deployment.app());
    Ok(said(&deployed, &came(&deployed, (app, debut), space)))
}

/// How the machine with its key in `dir` comes by the tokens that it brings for
/// what it built, `work`: it signs them itself.
fn signing(dir: &Path, work: Work) -> Result<Pass, NodeError> {
    let secret = SecretFile::of_node(dir).load()?;
    let key = secret.signing_key(KeyPurpose::Publishing);
    let signs = Machine::new(key, work).map_err(io::Error::other)?;
    Ok(Pass::Machine(Box::new(signs)))
}

/// What `deployed` did, for whoever asked for it, the last of which is what
/// `came` of the app.
fn said(deployed: &Deployed, came: &str) -> String {
    let Files {
        sent, there, since, ..
    } = deployed.files;
    let mut lines = Vec::new();
    if (sent, there) != (0, 0) {
        lines.push(format!("files: {sent} sent, {there} there already"));
    }
    for (what, count) in [
        ("told by what changed since older ones", since),
        ("files of older versions removed", deployed.removed),
    ] {
        if count > 0 {
            lines.push(format!("{what}: {count}"));
        }
    }
    lines.push(came.to_owned());
    lines.join("\n")
}

/// What came of `app` in the space `name`, which `deployed` put there as
/// `debut` says.
fn came(deployed: &Deployed, (app, debut): (&AppName, Debut), name: &SpaceName) -> String {
    let edition = deployed.edition;
    match debut {
        Debut::Live | Debut::Leaving(_) => {
            let within = KEPT_EVERY.as_secs();
            format!("ok: {name}'s shards run version {edition} of {app} within {within}s")
        }
        Debut::Trial => format!(
            "ok: {name} keeps version {edition} of {app} to try, at 0{edition}-{app}.{name} of \
             the nodes' --http-apps"
        ),
    }
}

/// A space as where an app and its files go: whoever joined its cluster
/// writes the bucket as it does any key.
#[derive(Debug)]
struct Here<'a> {
    joined: &'a Joined<'a>,
    /// The versions of the app it kept before.
    before: Option<Editions>,
    /// Where the files go, if there are any.
    bucket: Option<Bucket<Keys<'a, Client<Quic, Wall>>>>,
    /// What the setup of the app is told.
    setup: &'a Config,
}

impl<'a> Here<'a> {
    fn bucket(&self) -> Result<&Bucket<Keys<'a, Client<Quic, Wall>>>, NodeError> {
        let bucket = self.bucket.as_ref().ok_or(Refused::NoSuchBucket);
        Ok(bucket.map_err(oleaph_deploy::Unrecorded::from)?)
    }
}

impl Destination for Here<'_> {
    type Error = NodeError;

    async fn lacking(&self, keys: BTreeSet<ObjectKey>) -> Result<BTreeSet<ObjectKey>, NodeError> {
        Ok(self.bucket()?.lacking(keys).await?)
    }

    async fn before(&self, app: &AppName) -> Result<Vec<Families>, NodeError> {
        Ok(self.bucket()?.before(app).await?)
    }

    async fn record(
        &self,
        app: &AppName,
        edition: Edition,
        contents: &Contents,
    ) -> Result<(), NodeError> {
        let now = SystemTime::now();
        Ok(self.bucket()?.record(app, edition, contents, now).await?)
    }

    async fn file(&self, name: &FileName) -> Result<Option<Vec<u8>>, NodeError> {
        Ok(self.bucket()?.file(name).await?)
    }

    async fn keep(&self, key: &ObjectKey, body: Vec<u8>) -> Result<(), NodeError> {
        Ok(self.bucket()?.keep(key, body).await?)
    }

    async fn place(&self, version: Version<'_>) -> Result<Editions, NodeError> {
        let digest = Digest::component(&version.body);
        if self.before.is_none() && *self.setup != Config::default() {
            let telling = Install::Config {
                app: version.app.clone(),
                config: self.setup.clone(),
            };
            let _said = self.joined.install(telling).await?;
        }
        let (app, body) = (version.app.clone(), version.body);
        let install = Install::of((app, body), version.debut);
        let _said = self.joined.install(install).await?;
        let before = self.before.clone();
        let mut kept = before.unwrap_or_else(|| Editions::new(digest));
        kept.take(digest, version.debut);
        Ok(kept)
    }

    async fn tidy(&self, app: &AppName, kept: &Editions) -> Result<usize, NodeError> {
        match &self.bucket {
            Some(bucket) => Ok(bucket.tidy(app, kept, SystemTime::now()).await?),
            None => Ok(0),
        }
    }
}
