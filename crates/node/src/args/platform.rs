//! The service whose events a worker's program handles, as the command line
//! says it.

use std::path::{Path, PathBuf};

use crate::args::{Taken, UsageError, read};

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
}

impl Platform {
    /// The option that named it.
    const fn option(&self) -> &'static str {
        match self {
            Self::Discord(_) => DISCORD_TOKEN,
            Self::Slack(_) => SLACK_TOKENS,
            Self::Telegram(_) => TELEGRAM_TOKEN,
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

/// The options that say the platform, as far as they were read.
#[derive(Debug, Default)]
pub(super) struct Given {
    discord_token: Option<PathBuf>,
    discord: Option<(String, String)>,
    slack_tokens: Option<PathBuf>,
    slack: Option<String>,
    telegram_token: Option<PathBuf>,
    telegram: Option<String>,
}

const DISCORD_TOKEN: &str = "--discord-token";
const DISCORD: &str = "--discord";
const SLACK_TOKENS: &str = "--slack-tokens";
const SLACK: &str = "--slack";
const TELEGRAM_TOKEN: &str = "--telegram-token";
const TELEGRAM: &str = "--telegram";

impl Given {
    /// Takes `arg` and its value from `args`, if it is one of these options.
    pub(super) fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option| args.next().ok_or(UsageError::Missing(option));
        match arg {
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
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// The one platform that the options name.
    pub(super) fn platform(self) -> Result<Platform, UsageError> {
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
        let mut named = [discord, slack, telegram].into_iter().flatten();
        let first = named.next().ok_or(UsageError::Missing(
            "--discord-token, --slack-tokens or --telegram-token",
        ))?;
        match named.next() {
            Some(second) => Err(UsageError::Both(first.option(), second.option())),
            None => Ok(first),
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
