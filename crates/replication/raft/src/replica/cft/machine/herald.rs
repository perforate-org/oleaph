//! What the apps of a replica's shard publish, passed on by the replica
//! that proposed the call that publishes it, and by no other.

use std::fmt;
use std::sync::{Arc, OnceLock};

use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{AppName, LogEntry, Noted, Published, log};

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

/// What the command a replica applied last published and logged, until the replica
/// learns whether it is the one to pass it on.
#[derive(Debug)]
pub(super) struct Announcing {
    heralds: Heralds,
    published: Vec<(AppName, Published)>,
    logged: Vec<(AppName, LogEntry)>,
}

impl Announcing {
    /// Nothing yet, to pass on through `heralds`.
    pub(super) const fn through(heralds: Heralds) -> Self {
        Self {
            heralds,
            published: Vec::new(),
            logged: Vec::new(),
        }
    }

    /// Forgets what the command before published and logged: another replica passed
    /// it on.
    pub(super) fn begin(&mut self) {
        self.published.clear();
        self.logged.clear();
    }

    /// Notes what applying a command told: the messages it published, and
    /// what it logged.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        match noted {
            Noted::Published(app, published) => {
                self.published.push((app.clone(), published.clone()));
            }
            Noted::Logged(app, entry) => self.logged.push((app.clone(), entry.clone())),
            Noted::Key(..)
            | Noted::Txn(_)
            | Noted::Took(..)
            | Noted::Moment(_)
            | Noted::Partition(_)
            | Noted::Graphed(_)
            | Noted::Handed(_)
            | Noted::Burned(_)
            | _ => {}
        }
    }

    /// Passes on what the command published and logged, as apps of `space` on
    /// `shard`.
    pub(super) fn announce(&mut self, space: SpaceId, shard: ShardId) {
        let herald = self.heralds.0.get();
        for (app, published) in self.published.drain(..) {
            if let Some(herald) = herald {
                herald.herald(space, &app, &published);
            }
        }
        for (app, entry) in self.logged.drain(..) {
            log((space, shard.get()), (None, &app), entry);
        }
    }
}

/// An app that publishes, and a herald that notes what it is told.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::{Arc, LazyLock};

    use oleaph_shard::SpaceId;
    use oleaph_storage::{
        AppName, Body, Call, Calling, Chance, Command, Install, Interpret, Interpreted, Language,
        Level, Library, Lines, LogEntry, Place, Published, Said, Scribe, WriteBatch,
        interpret_with, log_with,
    };
    use parking_lot::Mutex;

    use super::Herald;

    /// The key of the app that holds what its last `draw` may draw from.
    pub(crate) const DRAWN: &str = "app/chat/drawn";

    /// A stand-in for an app's Wasm: a call publishes its procedure's name
    /// on the channel `room`, and `draw` writes what it may draw random values
    /// from to the key [`DRAWN`].
    struct Saying;

    /// What `chance` holds, or its name when it holds nothing.
    fn told(chance: Chance) -> Vec<u8> {
        match chance {
            Chance::Drawn(drawn) => drawn.to_vec(),
            Chance::Call | Chance::Missing | _ => format!("{chance:?}").into_bytes(),
        }
    }

    impl Interpret for Saying {
        fn interpret(
            &self,
            body: Body<'_>,
            call: &Call,
            session: &mut Calling<'_, '_>,
        ) -> Interpreted {
            let name = String::from_utf8_lossy(call.procedure_name().unwrap());
            if name == "draw" {
                session.write(WriteBatch::new().put(DRAWN, told(body.chance())));
                return Interpreted::Replied(Vec::new());
            }
            let mut lines = Lines::NONE;
            lines.push(Level::Info, &name);
            session.ran(0, lines);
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

    /// Keeps what the replicas of this process log.
    #[derive(Debug)]
    struct Notebook;

    /// What they logged: the shard, and what was said.
    static LOGGED: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

    impl Scribe for Notebook {
        fn log(&self, place: Place, app: &AppName, entry: LogEntry) {
            let space = Place::Space(SpaceId::DEFAULT.get().into());
            assert_eq!((place, app), (space, &chat()));
            let said = entry.lines().iter().map(|line| line.text().to_owned());
            LOGGED.lock().push((entry.shard(), said.collect()));
        }
    }

    /// The shards that logged `said` so far, once for each time.
    pub(crate) fn logged(said: &str) -> Vec<u64> {
        let logged = LOGGED.lock().clone();
        let of_it = logged.into_iter().filter(|(_, line)| line == said);
        of_it.map(|(shard, _)| shard).collect()
    }

    /// Installs the app that says what it is called.
    pub(crate) fn install() -> Command {
        static NOTEBOOK: LazyLock<Arc<dyn Scribe>> = LazyLock::new(|| Arc::new(Notebook));
        let _kept = log_with(Arc::downgrade(&NOTEBOOK));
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
