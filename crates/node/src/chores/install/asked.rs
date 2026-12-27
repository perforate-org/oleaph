//! What the console asks of the apps of the namespaces, whose records the meta
//! shard keeps: to change them, and to show them.

use std::collections::BTreeMap;

use oleaph_meta::{Day, Meta, NamespaceName, Registry};
use oleaph_net::{Quic, Replica};
use oleaph_storage::{AppName, Curb, Digest, Edition, Editions, Grants, Limits, Spent};

use super::told;
use crate::args::installation::{Installation, naming};

/// Has the shards of the namespace `name` install `installation`.
pub(crate) async fn install(
    meta: &Meta<'_, Replica, Quic>,
    name: NamespaceName,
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

/// The versions of `app` that the namespace `name` keeps, as `registry` says,
/// if it installed it.
fn kept(registry: &Registry, name: &NamespaceName, app: &AppName) -> Option<Editions> {
    let (_, namespace) = registry.namespaces().find(|(named, _)| *named == name)?;
    let (_, editions) = registry
        .apps(namespace.id())
        .find(|(kept, _)| *kept == app)?;
    Some(editions.clone())
}

pub(crate) async fn apps(meta: &Meta<'_, Replica, Quic>) -> String {
    match meta.registry().await {
        Ok(registry) => registry
            .namespaces()
            .map(|(name, namespace)| {
                let id = namespace.id();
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
                        let shown = |stage: &str, versions: &[Digest]| {
                            versions
                                .iter()
                                .map(|digest| format!(" {stage} {}", Edition::of(*digest)))
                                .collect::<Vec<_>>()
                                .concat()
                        };
                        let before = shown("before", editions.before());
                        let tried = shown("tried", editions.tried());
                        format!(
                            "{app} {}{before}{tried}{granted} burned {} stores {}{limited}{curbed}",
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
