//! Apps that are installed for the first time, each of which is set up before
//! it takes a call: what `specs/setup/setup.qnt` says of the records.
//!
//! ```text
//! starts/<id u32 BE>        how many first installs the space had, u64 LE
//! config/<id u32 BE><name>  what the app's setup is told
//! failed/<id u32 BE><name>  why the app's last first install failed, as text
//! ```
//!
//! A first install records the app as [`Start::Starting`], by a number that no
//! other install of the space has. The shard that holds the app's first key
//! sets it up, and its leader says what came of that here, by that number: the
//! app runs from then on, or it is not installed and its operator reads why.
//! What is said of an install that another one replaced changes nothing.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Config, Digest, Editions, Start};

use crate::apps::beginning;

use super::{self as data, Misfit};
use crate::Result;
use crate::apps::{editions, keep, named_key, spelled};

/// The prefix of the key of every space's count of first installs.
const STARTS: &[u8] = b"starts/";
/// The prefix of every app's config's key.
pub(in crate::apps) const CONFIGS: &[u8] = b"config/";
/// The first key after every app's config's.
pub(in crate::apps) const CONFIGS_END: &[u8] = b"config0";
/// The prefix of the key of why every app failed.
pub(in crate::apps) const FAILED: &[u8] = b"failed/";
/// The first key after those.
pub(in crate::apps) const FAILED_END: &[u8] = b"failed0";

/// What came of setting an app up.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a setup ends or it fails, and who reports one has to say which"
)]
pub enum Came {
    /// The app is set up, and takes calls on the shard that did it.
    Up,
    /// The setup failed for this reason, and the shard kept nothing of it.
    Failed(String),
}

/// What the leader of the shard that holds an app's first key says came of
/// setting the app up there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    space: SpaceId,
    app: AppName,
    number: u64,
    came: Came,
}

/// How far the first install of an app is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// The app is not installed.
    Absent,
    /// It is to be set up yet.
    Starting,
    /// It is set up.
    Running,
    /// It is not installed: its setup failed last time, for this reason.
    Failed(String),
}

const UP: u8 = 0;
const DOWN: u8 = 1;
const ABSENT: u8 = 2;
const STARTING: u8 = 3;

impl Progress {
    /// Writes `0 running | 1 failed bytes(reason) | 2 absent | 3 starting`.
    ///
    /// # Errors
    ///
    /// When the reason is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Running => out.push(UP),
            Self::Failed(reason) => {
                out.push(DOWN);
                put_bytes(out, reason.as_bytes())?;
            }
            Self::Absent => out.push(ABSENT),
            Self::Starting => out.push(STARTING),
        }
        Ok(())
    }

    /// Reads what [`Progress::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            UP => Self::Running,
            DOWN => Self::Failed(spelled(reader.bytes()?)?),
            ABSENT => Self::Absent,
            STARTING => Self::Starting,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

impl Started {
    /// That `came` of the install `number` of `app` in `space`: of a reason,
    /// its beginning.
    #[must_use]
    pub fn new((space, app): (SpaceId, AppName), number: u64, came: Came) -> Self {
        let came = match came {
            Came::Up => Came::Up,
            Came::Failed(reason) => Came::Failed(beginning(reason)),
        };
        Self {
            space,
            app,
            number,
            came,
        }
    }

    /// Writes `space u32 | bytes(name) | number u64 | (0 up | 1 failed
    /// bytes(reason))`.
    ///
    /// # Errors
    ///
    /// When the reason is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        put_bytes(out, self.app.as_str().as_bytes())?;
        out.extend_from_slice(&self.number.to_le_bytes());
        match &self.came {
            Came::Up => out.push(UP),
            Came::Failed(reason) => {
                out.push(DOWN);
                put_bytes(out, reason.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Reads what [`Started::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        let app = spelled(reader.bytes()?)?;
        let number = reader.read()?;
        let came = match reader.read::<u8>()? {
            UP => Came::Up,
            DOWN => Came::Failed(spelled(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new((space, app), number, came))
    }
}

/// The versions of `app`, which `space` does not run yet, at its first install
/// of `live`, in place of `kept`, which is not set up, if there is any.
pub(in crate::apps) fn begin(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    (kept, live): (Option<&Editions>, Digest),
) -> Result<std::result::Result<Editions, Misfit>> {
    let key = [STARTS, &space.get().to_be_bytes()].concat();
    let count = match txn.get(&key)? {
        None => 0,
        Some(count) => u64::from_le_bytes(count.try_into().map_err(|_| DecodeError::Invalid)?),
    };
    let number = count.saturating_add(1);
    let writing = match data::begin(txn, (space, app), (kept, live), number)? {
        Ok(writing) => writing,
        Err(unreadable) => return Ok(Err(unreadable)),
    };
    txn.put(key, number.to_le_bytes());
    txn.delete(failed_key(space, app));
    let begun = Editions::new(live).at(Start::Starting(number));
    Ok(Ok(begun.writes(writing)))
}

/// Records in `txn` what `started` says: whether that is news.
///
/// # Errors
///
/// When the versions of the app, or the count of the changes, do not read.
pub(crate) fn settle(txn: &mut impl Transaction, started: &Started) -> Result<bool> {
    let (space, app) = (started.space, &started.app);
    let Some(kept) = editions(txn, space, app)? else {
        return Ok(false);
    };
    if kept.start() != Start::Starting(started.number) {
        return Ok(false);
    }
    match &started.came {
        Came::Up => {
            data::began(txn, (space, app), &kept)?;
            let running = kept.clone().at(Start::Running);
            keep(txn, (space, app), Some(&kept), Some(&running))?;
        }
        Came::Failed(reason) => {
            keep(txn, (space, app), Some(&kept), None)?;
            txn.put(failed_key(space, app), reason.as_bytes());
        }
    }
    Ok(true)
}

/// How far the first install of `app` in `space` is, by what `txn` reads.
pub(crate) fn progress(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
) -> Result<Progress> {
    if let Some(kept) = editions(txn, space, app)? {
        return Ok(match kept.start() {
            Start::Running => Progress::Running,
            Start::Starting(_) => Progress::Starting,
        });
    }
    let failed = txn.get(&failed_key(space, app))?;
    Ok(match failed {
        Some(reason) => Progress::Failed(spelled(&reason)?),
        None => Progress::Absent,
    })
}

/// Has the setup of `other` told what that of `app` is.
pub(super) fn lend(
    txn: &mut impl Transaction,
    space: SpaceId,
    (app, other): (&AppName, &AppName),
) -> Result<()> {
    let key = named_key(CONFIGS, space, other);
    match txn.get(&named_key(CONFIGS, space, app))? {
        Some(config) => txn.put(key, config),
        None => txn.delete(key),
    }
    Ok(())
}

/// Records in `txn` what the setup of `app` is told.
pub(in crate::apps) fn tell(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    config: &Config,
) {
    let key = named_key(CONFIGS, space, app);
    if *config == Config::default() {
        txn.delete(key);
    } else {
        txn.put(key, config.bytes());
    }
}

/// Forgets in `txn` what `app` was told and why it failed.
pub(super) fn forget(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName)) {
    txn.delete(named_key(CONFIGS, space, app));
    txn.delete(failed_key(space, app));
}

/// The config a record holds: some, since an app told nothing keeps no record.
pub(in crate::apps) fn told(bytes: &[u8]) -> std::result::Result<Config, DecodeError> {
    Config::new(bytes)
        .ok()
        .filter(|config| *config != Config::default())
        .ok_or(DecodeError::Invalid)
}

/// The key of why the app `app` of the space `space` failed.
fn failed_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(FAILED, space, app)
}

#[cfg(test)]
pub(crate) mod tests {
    use futures_util::FutureExt as _;
    use oleaph_changes::Author;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::Transaction as _;
    use oleaph_shard::SpaceId;
    use oleaph_storage::{AppName, Config, Install, KvState, Manifest, Start, Sure as _};
    use proptest::prelude::*;

    use super::{Came, Progress, Started, progress, settle};
    use crate::alone::Alone;
    use crate::apps::MOST_TOLD;
    use crate::apps::history::Act;
    use crate::apps::tests::{Applying, recording, shop};
    use crate::apps::{Apps, Turned, record_version};
    use crate::nodes::placement::Reported;
    use crate::registry::{Registry, space_key};
    use crate::space::{Assurance, Space, SpaceName};
    use crate::{is_any_left, started};

    /// Has `meta` hear that the shop of `space`, which was installed once, is set
    /// up.
    pub(crate) fn set_up(meta: &Alone, space: SpaceId) {
        let up = Started::new((space, shop()), 1, Came::Up);
        let reported = started(meta, &up).now_or_never();
        assert!(matches!(reported, Some(Ok(Reported::Recorded))));
    }

    const GAMES: SpaceId = SpaceId::new(2);

    fn version(body: &[u8]) -> Install {
        Install::App {
            app: shop(),
            body: body.to_vec(),
        }
    }

    fn read(state: &KvState) -> Apps {
        Apps::read(state, Ok).unwrap()
    }

    /// How far the shop came, if it is installed.
    fn start(state: &KvState) -> Option<Start> {
        let apps = read(state);
        let mut of = apps.of(GAMES).map(|(_, editions)| editions.start());
        of.next()
    }

    /// Has `state` hear that `came` of the shop's install `number`: whether that
    /// is news.
    fn hears(state: &mut KvState, number: u64, came: Came) -> bool {
        let said = Started::new((GAMES, shop()), number, came);
        settle(&mut Applying::new(state), &said).unwrap()
    }

    #[test]
    fn an_app_runs_once_its_shard_says_that_it_is_set_up() {
        let mut kv = KvState::default();
        recording(&mut kv, GAMES, &version(b"one"));
        assert_eq!(start(&kv), Some(Start::Starting(1)));
        assert!(!hears(&mut kv, 2, Came::Up), "no such install");
        assert!(hears(&mut kv, 1, Came::Up));
        assert_eq!(start(&kv), Some(Start::Running));
        assert!(!hears(&mut kv, 1, Came::Up), "it runs already");
        assert!(!hears(&mut kv, 1, Came::Failed("late".into())));
        recording(&mut kv, GAMES, &version(b"two"));
        assert_eq!(start(&kv), Some(Start::Running), "the next needs none");
    }

    #[test]
    fn what_came_of_an_install_is_a_change_of_the_versions() {
        let mut kv = KvState::default();
        let changes = |state: &KvState| read(state).revision(GAMES).get();
        recording(&mut kv, GAMES, &version(b"one"));
        assert_eq!(changes(&kv), 1);
        assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
        assert_eq!(changes(&kv), 2, "the app is gone");
        assert!(is_any_left(&kv).sure(), "and its body is to go");
        recording(&mut kv, GAMES, &version(b"one"));
        assert!(!is_any_left(&kv).sure(), "it is needed again");
        assert!(hears(&mut kv, 2, Came::Up));
        assert_eq!(changes(&kv), 4, "it takes calls");
        assert!(!is_any_left(&kv).sure());
        assert!(!hears(&mut kv, 2, Came::Up));
        assert_eq!(changes(&kv), 4, "no news");
    }

    #[test]
    fn a_first_install_tells_how_far_it_is() {
        let mut kv = KvState::default();
        let far =
            |state: &mut KvState| progress(&mut Applying::new(state), (GAMES, &shop())).unwrap();
        assert_eq!(far(&mut kv), Progress::Absent);
        recording(&mut kv, GAMES, &version(b"one"));
        assert_eq!(far(&mut kv), Progress::Starting);
        assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
        assert_eq!(far(&mut kv), Progress::Failed("no currency".into()));
        recording(&mut kv, GAMES, &version(b"one"));
        assert!(hears(&mut kv, 2, Came::Up));
        assert_eq!(far(&mut kv), Progress::Running);
    }

    #[test]
    fn what_is_said_of_an_install_replaced_changes_nothing() {
        let mut kv = KvState::default();
        recording(&mut kv, GAMES, &version(b"one"));
        recording(&mut kv, GAMES, &version(b"two"));
        assert_eq!(start(&kv), Some(Start::Starting(2)));
        let apps = read(&kv);
        let (_, editions) = apps.of(GAMES).next().unwrap();
        assert!(editions.before().is_empty(), "the first never ran");
        assert!(!hears(&mut kv, 1, Came::Up));
        assert!(!hears(&mut kv, 1, Came::Failed("old".into())));
        assert_eq!(start(&kv), Some(Start::Starting(2)));
        // Nor when the app was removed between.
        recording(&mut kv, GAMES, &Install::Removal(shop()));
        assert!(!hears(&mut kv, 2, Came::Up), "it is gone");
        recording(&mut kv, GAMES, &version(b"two"));
        assert_eq!(start(&kv), Some(Start::Starting(3)));
    }

    #[test]
    fn a_setup_that_failed_leaves_its_reason_until_the_next() {
        let mut kv = KvState::default();
        let config = Config::new(*b"{}").unwrap();
        let telling = |told: &Config| Install::Config {
            app: shop(),
            config: told.clone(),
        };
        recording(&mut kv, GAMES, &telling(&config));
        recording(&mut kv, GAMES, &version(b"one"));
        assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
        assert_eq!(start(&kv), None);
        let apps = read(&kv);
        assert_eq!(
            apps.failed(GAMES).collect::<Vec<_>>(),
            [(&shop(), "no currency")]
        );
        assert_eq!(
            apps.configs(GAMES).collect::<Vec<_>>(),
            [(&shop(), &config)],
            "the next may be told the same"
        );
        let mut encoded = Vec::new();
        apps.encode(&mut encoded).unwrap();
        assert_eq!(Apps::decode(&mut Reader::new(&encoded), Ok), Ok(apps));

        recording(&mut kv, GAMES, &version(b"two"));
        assert_eq!(read(&kv).failed(GAMES).count(), 0, "it is tried anew");
        recording(&mut kv, GAMES, &telling(&Config::default()));
        assert_eq!(read(&kv).configs(GAMES).count(), 0);
        recording(&mut kv, GAMES, &telling(&config));
        assert!(hears(&mut kv, 2, Came::Failed("still none".into())));
        recording(&mut kv, GAMES, &Install::Removal(shop()));
        assert_eq!(read(&kv).failed(GAMES).count(), 0, "forgotten");
        assert_eq!(read(&kv).configs(GAMES).count(), 0);
    }

    #[test]
    fn a_registry_tells_why_an_app_is_not_there() {
        let mut kv = KvState::default();
        let name: SpaceName = "games".parse().unwrap();
        let mut space = Vec::new();
        Space::new(GAMES, Assurance::Cft)
            .encode(&mut space)
            .unwrap();
        Applying::new(&mut kv).put(space_key(&name), space);
        recording(&mut kv, GAMES, &version(b"one"));
        assert!(hears(&mut kv, 1, Came::Failed("no currency".into())));
        let registry = Registry::read(&kv).unwrap();
        let failed: Vec<_> = registry.failed(GAMES).collect();
        assert_eq!(failed, [(&shop(), "no currency")]);
        assert_eq!(registry.failed(SpaceId::DEFAULT).count(), 0);
    }

    #[test]
    fn installs_are_numbered_over_all_apps_of_a_space() {
        let mut kv = KvState::default();
        let mut begin = |space: u32, app: &str| {
            let app: AppName = app.parse().unwrap();
            let space = SpaceId::new(space);
            let (manifest, _) = Manifest::of(b"one");
            let mut txn = Applying::new(&mut kv);
            let live = oleaph_storage::Debut::Live;
            let act = Act::new(Author::Operator, 0);
            let turned = record_version(&mut txn, (space, &app), (&manifest, live), &act);
            assert_eq!(turned.unwrap(), Turned::Made);
            let apps = read(&kv);
            let mut of = apps.of(space).filter(|(name, _)| **name == app);
            of.next().unwrap().1.start()
        };
        assert_eq!(begin(2, "shop"), Start::Starting(1));
        assert_eq!(begin(2, "cart"), Start::Starting(2));
        assert_eq!(begin(3, "shop"), Start::Starting(1));
    }

    #[test]
    fn a_long_reason_is_cut_between_characters() {
        let long = "é".repeat(MOST_TOLD);
        let said = Started::new((GAMES, shop()), 1, Came::Failed(format!("x{long}")));
        let Came::Failed(kept) = &said.came else {
            panic!("it failed");
        };
        assert_eq!(kept.len(), MOST_TOLD - 1);
    }

    #[test]
    fn an_unknown_tag_is_no_report() {
        let mut encoded = Vec::new();
        let up = Started::new((GAMES, shop()), 1, Came::Up);
        up.encode(&mut encoded).unwrap();
        *encoded.last_mut().unwrap() = 2;
        let read = Started::decode(&mut Reader::new(&encoded));
        assert_eq!(read, Err(DecodeError::Tag(2)));
        let far = Progress::decode(&mut Reader::new(&[4]));
        assert_eq!(far, Err(DecodeError::Tag(4)));
    }

    proptest! {
        #[test]
        fn reading_a_report_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            drop(Started::decode(&mut Reader::new(&bytes)));
        }
    }
}
