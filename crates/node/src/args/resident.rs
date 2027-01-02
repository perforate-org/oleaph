//! A program that runs beside its cluster, and calls its apps.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use oleaph_storage::DaemonName;

use super::{Callee, Joining, Joins, Taken, UsageError, Work, platform, read};

/// A resident program, such as a bot in a chat, and how it joins the cluster
/// that keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resident {
    joining: Joining,
    daemon: DaemonName,
    work: Work,
    redis: Option<SocketAddr>,
    apps: BTreeSet<Callee>,
    program: String,
    args: Vec<String>,
    models: Option<PathBuf>,
}

impl Resident {
    /// How it joins its cluster, and the space that keeps its state.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The name its state is under.
    #[must_use]
    pub const fn daemon(&self) -> &DaemonName {
        &self.daemon
    }

    /// What the program handles.
    #[must_use]
    pub const fn work(&self) -> &Work {
        &self.work
    }

    /// Where the program finds a Redis server that keeps its data in the
    /// cluster, if it is to have one.
    #[must_use]
    pub const fn redis(&self) -> Option<SocketAddr> {
        self.redis
    }

    /// The apps that the program calls, each at a host of its own.
    pub fn apps(&self) -> impl Iterator<Item = &Callee> {
        self.apps.iter()
    }

    /// The file of the models that those apps may ask.
    #[must_use]
    pub fn models(&self) -> Option<&Path> {
        self.models.as_deref()
    }

    /// The program, and its arguments.
    #[must_use]
    pub fn program(&self) -> (&str, &[String]) {
        (&self.program, &self.args)
    }
}

/// What `oleaph daemon` is to run.
pub(super) fn daemon(mut args: impl Iterator<Item = String>) -> Result<Resident, UsageError> {
    let name = args.next().ok_or(UsageError::Missing("daemon"))?;
    let daemon = read("daemon", &name, |name| name.parse().ok())?;
    let mut joins = Joins::default();
    let mut given = platform::Given::default();
    let mut redis = None;
    let mut apps = BTreeSet::new();
    let mut models = None;
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken
            || given.take(&arg, &mut args)? == Taken::Taken
        {
            continue;
        }
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--redis" => {
                let addr = value("--redis")?;
                redis = Some(read("--redis", &addr, |addr| addr.parse().ok())?);
            }
            "--app" => {
                let app = value("--app")?;
                let _new = apps.insert(read("--app", &app, |app| app.parse().ok())?);
            }
            "--models" => models = Some(PathBuf::from(value("--models")?)),
            "--" => break,
            _ => return Err(UsageError::Option(arg)),
        }
    }
    Ok(Resident {
        joining: joins.joining()?,
        daemon,
        work: given.work()?,
        redis,
        apps,
        models,
        program: args.next().ok_or(UsageError::Missing("--"))?,
        args: args.collect(),
    })
}
