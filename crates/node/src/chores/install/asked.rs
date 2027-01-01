//! What the console asks of the apps of the spaces, whose records the meta
//! shard keeps: to change them, and to show them.

use std::collections::BTreeMap;

use oleaph_link::Roll;
use oleaph_meta::{
    Day, Enrolling, Meta, Publishers, Registry, Rollout, Space, SpaceName, Steering,
};
use oleaph_net::{Quic, Replica};
use oleaph_storage::{
    AppName, Curb, Edition, Editions, Grants, Limits, Pauses, Role, Spent, Start,
};

use super::versions::{Landed, landed, listed, naming, now, steered};
use super::{Unrecorded, enlisted, paused, publishers_told, recordable, recounted, told};
use crate::NodeError;
use crate::args::installation::{Inquiry, Installation, Publishing, Steer, Untold};

/// The apps of a space, as an operator of the node changes them.
pub(crate) struct Operated<'node> {
    meta: Meta<'node, Replica, Quic>,
    space: SpaceName,
}

impl<'node> Operated<'node> {
    /// Those of `space`, by `meta`.
    pub(crate) const fn new(meta: Meta<'node, Replica, Quic>, space: SpaceName) -> Self {
        Self { meta, space }
    }

    /// Does what `inquiry` asks of them, and tells what came of it.
    pub(crate) async fn inquire(self, inquiry: Inquiry) -> Result<String, NodeError> {
        match inquiry {
            Inquiry::Change(installation) => self.install(installation).await,
            Inquiry::Versions(app) => {
                let kept = kept(&self.meta.registry().await?, &self.space, &app);
                Ok(listed(&kept.ok_or(Untold::Uninstalled(app))?))
            }
            Inquiry::History(app) => self.history(app).await,
            Inquiry::Rollout(app, steer) => self.steer(app, steer).await,
            Inquiry::Migrations(app) => self.migrations(app).await,
            Inquiry::Pauses(app) => {
                let registry = self.meta.registry().await?;
                let _kept = kept(&registry, &self.space, &app)
                    .ok_or_else(|| Untold::Uninstalled(app.clone()))?;
                let id = registry.space(&self.space).map(Space::id);
                let mut pauses = id.into_iter().flat_map(|id| registry.pauses(id));
                let pauses = pauses.find(|(paused, _)| **paused == app);
                let pauses = pauses.map(|(_, pauses)| pauses.clone()).unwrap_or_default();
                Ok(paused(&app, &pauses, now()))
            }
            Inquiry::Publishers(publishing) => publishers(&self, &self.space, publishing).await,
        }
    }

    /// Has the shards of the space install `installation`.
    async fn install(self, installation: Installation) -> Result<String, NodeError> {
        let kept = match installation.turns() {
            Some(app) => kept(&self.meta.registry().await?, &self.space, app),
            None => None,
        };
        let install = recordable(&self.space, installation.read(kept.as_ref())?)?;
        let named = naming(&install, "");
        let installing = Box::pin(self.meta.install(self.space.clone(), install)).await?;
        let installed = told(&self.space, installing)?;
        Ok(format!("{installed}{named}"))
    }

    /// Tells which versions `app` was given, when, and by whom.
    async fn history(self, app: AppName) -> Result<String, NodeError> {
        let history = self.meta.history(self.space.clone(), app.clone()).await?;
        let history = history.ok_or(Unrecorded::Untold(self.space))?;
        Ok(recounted(&app, &history))
    }

    /// Does with the version of `app` that is on its way what `steering` says,
    /// and tells how far it is then, if it still is.
    pub(crate) async fn rolls(
        self,
        app: AppName,
        steering: Steering,
    ) -> Result<Option<Rollout>, NodeError> {
        let steered = self.meta.steer(self.space.clone(), app.clone(), steering);
        Ok(
            match landed((&self.space, &app), Box::pin(steered).await?)? {
                Landed::Underway(rollout) => Some(rollout),
                Landed::Settled(_) => None,
            },
        )
    }

    /// Asks what `steer` says of the version of `app` that is on its way to
    /// everybody.
    async fn steer(self, app: AppName, steer: Steer) -> Result<String, NodeError> {
        let send = async |steering| {
            let asked = self.meta.steer(self.space.clone(), app.clone(), steering);
            asked.await.map_err(NodeError::from)
        };
        Box::pin(steered((&self.space, &app), steer, send)).await
    }

    /// Tells how far `app` is with the data it keeps.
    async fn migrations(self, app: AppName) -> Result<String, NodeError> {
        let found = self.meta.migration(self.space.clone(), app).await?;
        let found = found.ok_or(Unrecorded::Unkept(self.space))?;
        Ok(found.to_string())
    }
}

impl Roll for Operated<'_> {
    type Error = NodeError;

    async fn enrol(&self, enrolling: Enrolling) -> Result<Publishers, NodeError> {
        let enrolled = Box::pin(self.meta.enrol(self.space.clone(), enrolling)).await?;
        Ok(enlisted(&self.space, enrolled)?)
    }
}

/// Asks or changes, as `publishing` says, who the publishers of the space
/// `name` are, which `roll` keeps.
pub(crate) async fn publishers<R: Roll<Error = NodeError>>(
    roll: &R,
    name: &SpaceName,
    publishing: Publishing,
) -> Result<String, NodeError> {
    let publishers = roll.enrol(publishing.numbered()?).await?;
    Ok(publishers_told(name, &publishers))
}

/// The versions of `app` that the space `name` keeps, as `registry` says,
/// if it installed it.
fn kept(registry: &Registry, name: &SpaceName, app: &AppName) -> Option<Editions> {
    let (_, space) = registry.spaces().find(|(named, _)| *named == name)?;
    let (_, editions) = registry.apps(space.id()).find(|(kept, _)| *kept == app)?;
    Some(editions.clone())
}

pub(crate) async fn apps(meta: &Meta<'_, Replica, Quic>) -> String {
    match meta.registry().await {
        Ok(registry) => registry
            .spaces()
            .map(|(name, space)| {
                let id = space.id();
                let grants: BTreeMap<&AppName, &Grants> = registry.grants(id).collect();
                let spent: BTreeMap<&AppName, Spent> = registry.spent(id).collect();
                let limits: BTreeMap<&AppName, Limits> = registry.limits(id).collect();
                let pauses: BTreeMap<&AppName, &Pauses> = registry.pauses(id).collect();
                let curbs: BTreeMap<&AppName, Curb> = registry.curbs(id, Day::today()).collect();
                let installed: Vec<String> = registry
                    .apps(id)
                    .map(|(app, editions)| {
                        let granted = grants
                            .get(app)
                            .map_or_else(String::new, |granted| format!(" grants {granted}"));
                        let used = spent.get(app).copied().unwrap_or_default();
                        let limited = limits
                            .get(app)
                            .map_or_else(String::new, |limits| format!(" limits {limits}"));
                        let curbed = curbs
                            .get(app)
                            .map_or_else(String::new, |curb| format!(" curbed {curb}"));
                        let barred = pauses.get(app).and_then(|all| all.at(now()).next());
                        let barred = barred.map_or("", |_one| " paused");
                        let beside: Vec<String> = editions
                            .roles()
                            .filter(|(role, _)| *role != Role::Live)
                            .map(|(role, digest)| format!(" {role} {}", Edition::of(digest)))
                            .collect();
                        let beside = beside.concat();
                        let starting = match editions.start() {
                            Start::Running => "",
                            Start::Starting(_) => " starting",
                        };
                        format!(
                            "{app} {}{starting}{beside}{granted} burned {} stores {}{limited}{curbed}{barred}",
                            editions.live().hex(),
                            used.fuel(),
                            used.stored()
                        )
                    })
                    .chain(
                        registry
                            .failed(id)
                            .map(|(app, reason)| format!("{app} not installed, its setup failed: {reason:?}")),
                    )
                    .collect();
                let may = registry.allowance(id);
                std::iter::once(format!(
                    "{name} {} writes {} fuel {} read-fuel {} memory {} http calls {} searches {} changes {}",
                    registry.writers(id),
                    may.fuel(),
                    may.read_fuel(),
                    may.heap(),
                    may.bodies(),
                    registry.destinations(id),
                    registry.searchable(id),
                    registry.recording(id)
                ))
                .chain(installed)
                .collect::<Vec<String>>()
                .join(" ")
            })
            .collect::<Vec<String>>()
            .join("\n"),
        Err(error) => format!("error: {error}"),
    }
}
