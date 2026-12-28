//! What the console asks of the apps of the spaces, whose records the meta
//! shard keeps: to change them, and to show them.

use std::collections::BTreeMap;

use oleaph_meta::{Day, Meta, Registry, SpaceName};
use oleaph_net::{Quic, Replica};
use oleaph_storage::{AppName, Curb, Edition, Editions, Grants, Limits, Role, Spent};

use super::versions::{listed, naming, rolled};
use super::{Unrecorded, enlisted, recounted, told};
use crate::args::installation::publishing::Publishing;
use crate::args::installation::steering::Steer;
use crate::args::installation::{Inquiry, Installation, Untold};

/// Does what `inquiry` asks of the apps of the space `name`, and tells what
/// came of it.
pub(crate) async fn inquire(
    meta: &Meta<'_, Replica, Quic>,
    name: SpaceName,
    inquiry: Inquiry,
) -> String {
    match inquiry {
        Inquiry::Change(installation) => install(meta, name, installation).await,
        Inquiry::Versions(app) => match meta.registry().await {
            Ok(registry) => kept(&registry, &name, &app).map_or_else(
                || format!("error: {}", Untold::Uninstalled(app)),
                |kept| listed(&kept),
            ),
            Err(error) => format!("error: {error}"),
        },
        Inquiry::History(app) => history(meta, name, app).await,
        Inquiry::Rollout(app, steer) => rollout(meta, (name, app), steer).await,
        Inquiry::Publishers(publishing) => publishers(meta, name, publishing).await,
    }
}

/// Has the shards of the space `name` install `installation`.
async fn install(
    meta: &Meta<'_, Replica, Quic>,
    name: SpaceName,
    installation: Installation,
) -> String {
    let kept = match installation.turns() {
        Some(app) => match meta.registry().await {
            Ok(registry) => kept(&registry, &name, app),
            Err(error) => return format!("error: {error}"),
        },
        None => None,
    };
    let install = match installation.read(kept.as_ref()) {
        Ok(install) => install,
        Err(error) => return format!("error: {error}"),
    };
    let named = naming(&install, "");
    match Box::pin(meta.install(name.clone(), install)).await {
        Ok(installing) => match told(&name, installing) {
            Ok(installed) => format!("{installed}{named}"),
            Err(uninstalled) => format!("error: {uninstalled}"),
        },
        Err(error) => format!("error: {error}"),
    }
}

/// Asks or changes who the publishers of the space `name` are.
async fn publishers(
    meta: &Meta<'_, Replica, Quic>,
    name: SpaceName,
    publishing: Publishing,
) -> String {
    let enrolling = match publishing.numbered() {
        Ok(enrolling) => enrolling,
        Err(error) => return format!("error: {error}"),
    };
    match Box::pin(meta.enrol(name.clone(), enrolling)).await {
        Ok(enrolled) => {
            enlisted(&name, enrolled).unwrap_or_else(|unrecorded| format!("error: {unrecorded}"))
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Tells which versions `app` of the space `name` was given, when, and by whom.
async fn history(meta: &Meta<'_, Replica, Quic>, name: SpaceName, app: AppName) -> String {
    match meta.history(name.clone(), app.clone()).await {
        Ok(Some(history)) => recounted(&app, &history),
        Ok(None) => format!("error: {}", Unrecorded::Untold(name)),
        Err(error) => format!("error: {error}"),
    }
}

/// Asks what `steer` says of the version of `app` in the space `name` that is on
/// its way to everybody.
async fn rollout(
    meta: &Meta<'_, Replica, Quic>,
    (name, app): (SpaceName, AppName),
    steer: Steer,
) -> String {
    let send = async |steering| meta.steer(name.clone(), app.clone(), steering).await;
    match Box::pin(steer.ask(send)).await {
        Ok(rolling) => rolled((&name, &app), rolling)
            .unwrap_or_else(|unrecorded| format!("error: {unrecorded}")),
        Err(error) => format!("error: {error}"),
    }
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
                        let beside: Vec<String> = editions
                            .roles()
                            .filter(|(role, _)| *role != Role::Live)
                            .map(|(role, digest)| format!(" {role} {}", Edition::of(digest)))
                            .collect();
                        let beside = beside.concat();
                        format!(
                            "{app} {}{beside}{granted} burned {} stores {}{limited}{curbed}",
                            editions.live().hex(),
                            used.fuel(),
                            used.stored()
                        )
                    })
                    .collect();
                let may = registry.allowance(id);
                std::iter::once(format!(
                    "{name} {} writes {} fuel {} read-fuel {} memory {} http calls {} searches {}",
                    registry.writers(id),
                    may.fuel(),
                    may.read_fuel(),
                    may.heap(),
                    may.bodies(),
                    registry.destinations(id),
                    registry.searchable(id)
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
