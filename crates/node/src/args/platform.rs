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

/// The options that say the platform, as far as they were read.
#[derive(Debug, Default)]
pub(super) struct Given {
    discord_token: Option<PathBuf>,
    discord: Option<(String, String)>,
    slack_tokens: Option<PathBuf>,
    slack: Option<String>,
}

const DISCORD_TOKEN: &str = "--discord-token";
const DISCORD: &str = "--discord";
const SLACK_TOKENS: &str = "--slack-tokens";
const SLACK: &str = "--slack";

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
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// The one platform that the options name.
    pub(super) fn platform(self) -> Result<Platform, UsageError> {
        match (self.discord_token, self.slack_tokens) {
            (Some(_), Some(_)) => Err(UsageError::Both(DISCORD_TOKEN, SLACK_TOKENS)),
            (Some(_), None) if self.slack.is_some() => {
                Err(UsageError::Without(SLACK, SLACK_TOKENS))
            }
            (None, Some(_)) if self.discord.is_some() => {
                Err(UsageError::Without(DISCORD, DISCORD_TOKEN))
            }
            (Some(token), None) => Ok(Platform::Discord(Discord {
                token,
                at: self.discord,
            })),
            (None, Some(tokens)) => Ok(Platform::Slack(Slack {
                tokens,
                at: self.slack,
            })),
            (None, None) => Err(UsageError::Missing("--discord-token or --slack-tokens")),
        }
    }
}
