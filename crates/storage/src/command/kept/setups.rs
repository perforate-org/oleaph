//! What the setups of a shard's apps are told, and an install whose setup
//! has yet to run.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::command::app::AppName;
use crate::command::call::Call;
use crate::command::install::{Config, Editions, Install};
use crate::command::kept::rewriting::Rewriting;

/// What the setup of each app is told, for the apps told any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Setups(BTreeMap<AppName, Config>);

/// An install that is made, but for its app's setup.
#[derive(Debug)]
#[must_use = "it is settled once the setup ran, or did not"]
pub(crate) struct Begun {
    app: AppName,
    /// The versions of the app before.
    before: Option<Editions>,
    /// How far the shard was with the app's values before.
    rewriting: Option<Rewriting>,
}

impl Begun {
    /// The install of `app`, which had the versions `before`, with the shard
    /// as far with its values as `rewriting` says.
    pub(super) const fn new(
        app: AppName,
        before: Option<Editions>,
        rewriting: Option<Rewriting>,
    ) -> Self {
        Self {
            app,
            before,
            rewriting,
        }
    }

    /// The app installed, and the versions it had before and how far the
    /// shard was with its values.
    pub(super) fn into_parts(self) -> (AppName, Option<Editions>, Option<Rewriting>) {
        (self.app, self.before, self.rewriting)
    }
}

impl Setups {
    /// The setup of `app` is told `config`.
    pub(super) fn tell(&mut self, app: AppName, config: Config) {
        if config == Config::default() {
            self.forget(&app);
        } else {
            let _was = self.0.insert(app, config);
        }
    }

    /// The setup of `app` is told nothing any more.
    pub(super) fn forget(&mut self, app: &AppName) {
        let _was = self.0.remove(app);
    }

    /// The call that sets up `app`.
    pub(super) fn call(&self, app: &AppName) -> Call {
        let config = self.0.get(app).cloned().unwrap_or_default();
        Call::setup(app.clone(), &config)
    }

    /// The apps told anything, each with what, in name order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&AppName, &Config)> {
        self.0.iter()
    }

    /// Appends what each is told, as the [`Install::Config`] that did, in app
    /// name order.
    pub(super) fn encode_all(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.iter().try_for_each(|(app, config)| {
            let install = Install::Config {
                app: app.clone(),
                config: config.clone(),
            };
            install.encode(out).map_err(io::Error::other)
        })
    }

    /// Appends `count u32`, and what [`Setups::encode_all`] does.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        self.encode_all(out)
    }

    /// Reads what [`Setups::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut told: BTreeMap<AppName, Config> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let Install::Config { app, config } = Install::decode(reader)? else {
                return Err(DecodeError::Invalid);
            };
            let in_order = told
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || config == Config::default() {
                return Err(DecodeError::Invalid);
            }
            let _new = told.insert(app, config);
        }
        Ok(Self(told))
    }
}
