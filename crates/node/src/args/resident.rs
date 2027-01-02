//! A program that runs beside its cluster, as the command line says it: how it
//! joins, the service whose events it handles, and the apps it calls.

use std::collections::BTreeSet;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use oleaph_meta::SpaceName;
use oleaph_storage::{AppName, DaemonName};

use crate::args::{Joining, Joins, Taken, UsageError, read, space};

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
    let mut given = Given::default();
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

/// What the program of a daemon handles.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Work {
    /// The events of a service.
    Events(Platform),
    /// The requests of apps.
    Requests(Askers),
    /// Both, one after the other.
    Both(Platform, Askers),
}

impl Work {
    /// Whose requests it handles, if any app's.
    #[must_use]
    pub const fn askers(&self) -> Option<&Askers> {
        match self {
            Self::Events(_) => None,
            Self::Requests(askers) | Self::Both(_, askers) => Some(askers),
        }
    }
}

/// The apps that may ask something of the program: those of its own space,
/// and those of the others that the command line names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Askers {
    others: BTreeSet<SpaceName>,
}

impl Askers {
    /// The spaces besides the daemon's own.
    pub fn others(&self) -> impl Iterator<Item = &SpaceName> {
        self.others.iter()
    }
}

/// Who the program talks to, and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Platform {
    /// Discord, as a bot.
    Discord(Discord),
    /// Slack, as an app that uses Socket Mode.
    Slack(Slack),
    /// Telegram, as a bot that asks for its updates.
    Telegram(Telegram),
    /// Twitch, as a bot that gets its events over a WebSocket.
    Twitch(Twitch),
}

impl Platform {
    /// The option that named it.
    const fn option(&self) -> &'static str {
        match self {
            Self::Discord(_) => DISCORD_TOKEN,
            Self::Slack(_) => SLACK_TOKENS,
            Self::Telegram(_) => TELEGRAM_TOKEN,
            Self::Twitch(_) => TWITCH_CREDENTIALS,
        }
    }
}

/// A bot on Discord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discord {
    token: PathBuf,
    at: Option<(String, String)>,
}

impl Discord {
    /// The file of the bot's token.
    #[must_use]
    pub fn token(&self) -> &Path {
        &self.token
    }

    /// The URLs of the Gateway and of the HTTP API, unless the real ones.
    #[must_use]
    pub fn at(&self) -> Option<(&str, &str)> {
        self.at.as_ref().map(|(gateway, api)| (&**gateway, &**api))
    }
}

/// An app on Slack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slack {
    tokens: PathBuf,
    at: Option<String>,
}

impl Slack {
    /// The file of the app's token and the bot's.
    #[must_use]
    pub fn tokens(&self) -> &Path {
        &self.tokens
    }

    /// The URL of its HTTP API, unless the real one.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }
}

/// A bot on Telegram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telegram {
    token: PathBuf,
    at: Option<String>,
}

impl Telegram {
    /// The file of the bot's token.
    #[must_use]
    pub fn token(&self) -> &Path {
        &self.token
    }

    /// The URL of its Bot API, unless the real one.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }
}

/// A bot on Twitch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Twitch {
    credentials: PathBuf,
    at: Option<String>,
}

impl Twitch {
    /// The file of the app's id, its secret and the refresh token.
    #[must_use]
    pub fn credentials(&self) -> &Path {
        &self.credentials
    }

    /// The URL that stands for all of its hosts, unless the real ones.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }
}

/// The options that say what the program handles, as far as they were read.
#[derive(Debug, Default)]
pub(super) struct Given {
    askers: Option<Askers>,
    discord_token: Option<PathBuf>,
    discord: Option<(String, String)>,
    slack_tokens: Option<PathBuf>,
    slack: Option<String>,
    telegram_token: Option<PathBuf>,
    telegram: Option<String>,
    twitch_credentials: Option<PathBuf>,
    twitch: Option<String>,
}

const SERVE: &str = "--serve";
const SERVE_SPACE: &str = "--serve-space";
const DISCORD_TOKEN: &str = "--discord-token";
const DISCORD: &str = "--discord";
const SLACK_TOKENS: &str = "--slack-tokens";
const SLACK: &str = "--slack";
const TELEGRAM_TOKEN: &str = "--telegram-token";
const TELEGRAM: &str = "--telegram";
const TWITCH_CREDENTIALS: &str = "--twitch-credentials";
const TWITCH: &str = "--twitch";

impl Given {
    /// Takes `arg` and its value from `args`, if it is one of these options.
    pub(super) fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option| args.next().ok_or(UsageError::Missing(option));
        match arg {
            SERVE => {
                let _askers = self.askers.get_or_insert_default();
            }
            SERVE_SPACE => {
                let other = space(SERVE_SPACE, &value(SERVE_SPACE)?)?;
                let askers = self.askers.get_or_insert_default();
                let _new = askers.others.insert(other);
            }
            DISCORD_TOKEN => self.discord_token = Some(value(DISCORD_TOKEN)?.into()),
            DISCORD => {
                let urls = |text: &str| {
                    let (gateway, api) = text.split_once(',')?;
                    Some((gateway.to_owned(), api.to_owned()))
                };
                self.discord = Some(read(DISCORD, &value(DISCORD)?, urls)?);
            }
            SLACK_TOKENS => self.slack_tokens = Some(value(SLACK_TOKENS)?.into()),
            SLACK => self.slack = Some(value(SLACK)?),
            TELEGRAM_TOKEN => self.telegram_token = Some(value(TELEGRAM_TOKEN)?.into()),
            TELEGRAM => self.telegram = Some(value(TELEGRAM)?),
            TWITCH_CREDENTIALS => {
                self.twitch_credentials = Some(value(TWITCH_CREDENTIALS)?.into());
            }
            TWITCH => self.twitch = Some(value(TWITCH)?),
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// What the options say that the program handles.
    pub(super) fn work(mut self) -> Result<Work, UsageError> {
        let askers = self.askers.take();
        match (self.platform()?, askers) {
            (Some(platform), None) => Ok(Work::Events(platform)),
            (Some(platform), Some(askers)) => Ok(Work::Both(platform, askers)),
            (None, Some(askers)) => Ok(Work::Requests(askers)),
            (None, None) => Err(UsageError::Missing(
                "--discord-token, --slack-tokens, --telegram-token, --twitch-credentials or --serve",
            )),
        }
    }

    /// The one platform that the options name, if they name any.
    fn platform(self) -> Result<Option<Platform>, UsageError> {
        let discord = with(
            (DISCORD_TOKEN, self.discord_token),
            (DISCORD, self.discord),
            |token, at| Platform::Discord(Discord { token, at }),
        )?;
        let slack = with(
            (SLACK_TOKENS, self.slack_tokens),
            (SLACK, self.slack),
            |tokens, at| Platform::Slack(Slack { tokens, at }),
        )?;
        let telegram = with(
            (TELEGRAM_TOKEN, self.telegram_token),
            (TELEGRAM, self.telegram),
            |token, at| Platform::Telegram(Telegram { token, at }),
        )?;
        let twitch = with(
            (TWITCH_CREDENTIALS, self.twitch_credentials),
            (TWITCH, self.twitch),
            |credentials, at| Platform::Twitch(Twitch { credentials, at }),
        )?;
        let mut named = [discord, slack, telegram, twitch].into_iter().flatten();
        match (named.next(), named.next()) {
            (Some(first), Some(second)) => Err(UsageError::Both(first.option(), second.option())),
            (first, _) => Ok(first),
        }
    }
}

/// The platform that the file `secret` is for, if one is given. Only then may
/// another place of it be named, with `at`.
fn with<T>(
    (secret_option, secret): (&'static str, Option<PathBuf>),
    (at_option, at): (&'static str, Option<T>),
    platform: impl FnOnce(PathBuf, Option<T>) -> Platform,
) -> Result<Option<Platform>, UsageError> {
    match secret {
        None if at.is_some() => Err(UsageError::Without(at_option, secret_option)),
        secret => Ok(secret.map(|secret| platform(secret, at))),
    }
}

/// An app that a daemon's program calls: one of the daemon's space, or, as
/// `<app>.<space>`, one of another space.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Callee {
    space: Option<SpaceName>,
    app: AppName,
}

/// Text that names no [`Callee`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("an app is named <app>, or <app>.<space> in another space")]
pub struct BadCallee;

impl Callee {
    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The space it is of, if that is not the daemon's.
    #[must_use]
    pub const fn space(&self) -> Option<&SpaceName> {
        self.space.as_ref()
    }

    /// The host at which the program finds it.
    #[must_use]
    pub fn host(&self) -> String {
        oleaph_http::inside_host(&self.app, self.space.as_ref().map(SpaceName::as_str))
    }
}

impl FromStr for Callee {
    type Err = BadCallee;

    fn from_str(text: &str) -> Result<Self, BadCallee> {
        let (app, space) = match text.split_once('.') {
            Some((app, space)) => (app, Some(space.parse().map_err(|_| BadCallee)?)),
            None => (text, None),
        };
        let app = app.parse().map_err(|_| BadCallee)?;
        Ok(Self { space, app })
    }
}

impl fmt::Display for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.space {
            Some(space) => write!(f, "{}.{space}", self.app),
            None => self.app.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BadCallee, Callee};

    //= docs/daemons.md#calling-an-app
    //# The address is `http://`, the app's name, then `.oleaph.internal`.
    #[test]
    fn an_app_is_at_a_host_of_its_own() {
        for (text, host) in [
            ("shop", "shop.oleaph.internal"),
            ("shop.market", "shop.market.oleaph.internal"),
        ] {
            let callee: Callee = text.parse().unwrap();
            assert_eq!(callee.to_string(), text);
            assert_eq!(callee.host(), host);
        }
        for bad in ["", "Shop", "shop.", ".market", "shop.market.other"] {
            assert_eq!(bad.parse::<Callee>(), Err(BadCallee), "{bad:?}");
        }
    }
}
