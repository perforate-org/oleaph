//! What the apps of a replica's shard publish, passed on by the replica
//! that proposed the call that publishes it, and by no other.

use std::fmt;
use std::sync::{Arc, OnceLock};

use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Noted, Published};

/// Who passes on what the apps of a node's shards publish.
pub trait Herald: Send + Sync + fmt::Debug {
    /// Passes on `published`, by `app` of `space`. A replica calls it
    /// between the commands it applies, in the order they apply: it does
    /// not wait.
    fn herald(&self, space: SpaceId, app: &AppName, published: &Published);
}

/// The herald of a store's replicas, once it has one: what is published
/// before is gone.
#[derive(Debug, Clone, Default)]
pub(crate) struct Heralds(Arc<OnceLock<Arc<dyn Herald>>>);

impl Heralds {
    /// Has `herald` pass on what is published from now on, unless one
    /// does already.
    pub(crate) fn appoint(&self, herald: Arc<dyn Herald>) {
        let _first = self.0.set(herald);
    }
}

/// What the command a replica applied last published, until the replica
/// learns whether it is the one to pass it on.
#[derive(Debug)]
pub(super) struct Announcing {
    heralds: Heralds,
    published: Vec<(AppName, Published)>,
}

impl Announcing {
    /// Nothing yet, to pass on through `heralds`.
    pub(super) const fn through(heralds: Heralds) -> Self {
        Self {
            heralds,
            published: Vec::new(),
        }
    }

    /// Forgets what the command before published: another replica passed
    /// it on.
    pub(super) fn begin(&mut self) {
        self.published.clear();
    }

    /// Notes what applying a command told: the messages it published.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        if let Noted::Published(app, published) = noted {
            self.published.push((app.clone(), published.clone()));
        }
    }

    /// Passes on what the command published, as apps of `space`.
    pub(super) fn announce(&mut self, space: SpaceId) {
        let herald = self.heralds.0.get();
        for (app, published) in self.published.drain(..) {
            if let Some(herald) = herald {
                herald.herald(space, &app, &published);
            }
        }
    }
}

/// An app that publishes, and a herald that notes what it is told.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use oleaph_shard::SpaceId;
    use oleaph_storage::{
        AppName, Body, Call, Calling, Command, Install, Interpret, Interpreted, Language, Library,
        Published, Said, interpret_with,
    };
    use parking_lot::Mutex;

    use super::Herald;

    /// A stand-in for an app's Wasm: a call publishes its procedure's name
    /// on the channel `room`.
    struct Saying;

    impl Interpret for Saying {
        fn interpret(
            &self,
            _body: Body<'_>,
            call: &Call,
            session: &mut Calling<'_, '_>,
        ) -> Interpreted {
            let name = String::from_utf8_lossy(call.procedure_name().unwrap());
            session.publish(Published::new("room", Said::Text(name.into())));
            Interpreted::Replied(Vec::new())
        }

        fn register(&self, _code: &[u8]) -> Result<Library, String> {
            Err("no libraries".to_owned())
        }
    }

    /// The app that says what it is called.
    pub(crate) fn chat() -> AppName {
        "chat".parse().unwrap()
    }

    /// Installs the app that says what it is called.
    pub(crate) fn install() -> Command {
        let _given = interpret_with(Language::Wasm, Arc::new(Saying));
        Command::Install(Install::App {
            app: chat(),
            body: b"saying".to_vec(),
        })
    }

    /// Has the app publish `said`.
    pub(crate) fn say(said: &str) -> Command {
        Command::Call(Call::app(chat(), said.into(), Vec::new(), Vec::new()))
    }

    /// Notes what it is told to pass on.
    #[derive(Debug, Default)]
    pub(crate) struct Heard(Mutex<Vec<String>>);

    impl Heard {
        /// What it was told so far.
        pub(crate) fn so_far(&self) -> Vec<String> {
            self.0.lock().clone()
        }
    }

    impl Herald for Heard {
        fn herald(&self, space: SpaceId, app: &AppName, published: &Published) {
            assert_eq!(
                (space, app, published.channel()),
                (SpaceId::DEFAULT, &chat(), "room")
            );
            if let Said::Text(text) = published.said() {
                self.0.lock().push(text.to_string());
            }
        }
    }
}
