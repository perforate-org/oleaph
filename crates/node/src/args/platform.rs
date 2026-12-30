//! The service whose events a daemon's program handles, as the command line
//! says it.

use std::path::{Path, PathBuf};

use crate::args::{Taken, UsageError, read};

/// What the program of a daemon handles.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Work {
    /// The events of a service.
    Events(Platform),
    /// The requests of the apps of its space.
    Requests,
    /// Both, one after the other.
    Both(Platform),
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

/// Whether the apps of its space may ask something of the program.
#[derive(Debug, Default)]
enum Serving {
    #[default]
    Nobody,
    Apps,
}

/// The options that say what the program handles, as far as they were read.
#[derive(Debug, Default)]
pub(super) struct Given {
    serving: Serving,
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
            SERVE => self.serving = Serving::Apps,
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
        let serving = std::mem::take(&mut self.serving);
        match (self.platform()?, serving) {
            (Some(platform), Serving::Nobody) => Ok(Work::Events(platform)),
            (Some(platform), Serving::Apps) => Ok(Work::Both(platform)),
            (None, Serving::Apps) => Ok(Work::Requests),
            (None, Serving::Nobody) => Err(UsageError::Missing(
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
