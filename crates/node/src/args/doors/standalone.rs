//! A node that is a search engine of its own: one machine, its indexes
//! and their documents over HTTP, and nothing of a cluster to say.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::{fs, io};

use oleaph_follow::Source;
use oleaph_raft::{NodeId, Waiting};
use oleaph_search::{Access, IndexName, Key};
use oleaph_shard::Ceiling;

use crate::args::upkeep::Upkeep;

use crate::args::archival::key::create;
use crate::args::{Callers, Ceilings, Heat, Settings, Shown, Start, UsageError, addr, model, read};

/// Where it answers unless told.
const LISTEN: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 7700);

/// The one node of its cluster.
const ALONE: NodeId = NodeId::new(1);

/// Where a search engine answers, and whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answering {
    listen: SocketAddr,
    /// The file of the key that may do everything, if it asks for keys.
    key: Option<PathBuf>,
    /// The file that says which tables fill indexes, if any does.
    sources: Option<PathBuf>,
}

impl Answering {
    /// Where it listens.
    #[must_use]
    pub const fn listen(&self) -> SocketAddr {
        self.listen
    }

    /// Whom it answers: with keys, by the one in its file, which is made if
    /// there is none.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or written or holds something else, or
    /// the system has no randomness.
    pub fn access(&self) -> io::Result<Access> {
        let Some(path) = &self.key else {
            return Ok(Access::Local);
        };
        if path.try_exists()? {
            return read_key(path).map(Access::Keyed);
        }
        let made = Key::random()?;
        create(path, &made.to_string())?;
        Ok(Access::Keyed(made))
    }

    /// The tables that fill indexes, each by the index.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or holds something else.
    pub fn sources(&self) -> io::Result<BTreeMap<IndexName, Source>> {
        let Some(path) = &self.sources else {
            return Ok(BTreeMap::new());
        };
        let unread = |error: String| io::Error::other(format!("{}: {error}", path.display()));
        let text = fs::read_to_string(path).map_err(|error| unread(error.to_string()))?;
        let sources = Source::read_all(&text).map_err(|error| unread(error.to_string()))?;
        let named = sources.into_iter().map(|(index, source)| {
            let name = index.parse::<IndexName>();
            let name = name.map_err(|error| unread(format!("{index}: {error}")))?;
            Ok((name, source))
        });
        named.collect()
    }
}

/// The key in the file `path`.
fn read_key(path: &Path) -> io::Result<Key> {
    let unread = |error: String| io::Error::other(format!("{}: {error}", path.display()));
    let text = fs::read_to_string(path).map_err(|error| unread(error.to_string()))?;
    text.trim()
        .parse()
        .map_err(|error| unread(format!("{error}")))
}

/// What `oleaph search` runs: a node that founds a cluster of its own, unless
/// its directory holds one, and that no other node reaches.
pub(in crate::args) fn search(
    mut args: impl Iterator<Item = String>,
) -> Result<Settings, UsageError> {
    let (mut dir, mut listen, mut key, mut sources) = (None, LISTEN, None, None);
    let (mut embedder, mut reranker) = (None, None);
    while let Some(arg) = args.next() {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--dir" => dir = Some(PathBuf::from(value("--dir")?)),
            "--listen" => listen = read("--listen", &value("--listen")?, addr)?,
            "--admin-key" => key = Some(PathBuf::from(value("--admin-key")?)),
            "--sources" => sources = Some(PathBuf::from(value("--sources")?)),
            "--embedder" => embedder = Some(read("--embedder", &value("--embedder")?, model)?),
            "--reranker" => reranker = Some(read("--reranker", &value("--reranker")?, model)?),
            _ => return Err(UsageError::Option(arg)),
        }
    }
    if key.is_none() && !listen.ip().is_loopback() {
        return Err(UsageError::Exposed(listen));
    }
    Ok(Settings {
        id: ALONE,
        dir: dir.ok_or(UsageError::Missing("--dir"))?,
        listen: SocketAddr::new(LISTEN.ip(), 0),
        peers: Vec::new(),
        callers: Callers::default(),
        founding: 0,
        charters: Vec::new(),
        trusted: Vec::new(),
        upkeep: Upkeep::DEFAULT,
        // Shards score what they find each by its own statistics, and no
        // other node would lead one, so an index stays on one.
        ceilings: Ceilings::new(Ceiling::PAGED, Ceiling::PAGED).heated(Heat::NEVER),
        shown: Shown::default(),
        redis: None,
        http: None,
        postgres: None,
        s3: None,
        keeper: None,
        embedder,
        reranker,
        models: None,
        judge: None,
        waiting: Waiting::Asleep,
        archive: None,
        start: Start::Found,
        searches: Some(Answering {
            listen,
            key,
            sources,
        }),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oleaph_search::Access;

    use super::{Answering, LISTEN};

    #[test]
    fn the_first_key_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let answering = |key| Answering {
            listen: LISTEN,
            key,
            sources: None,
        };
        assert!(matches!(answering(None).access(), Ok(Access::Local)));
        let keyed = answering(Some(path.clone()));
        let key = |access| match access {
            Ok(Access::Keyed(key)) => key,
            other => panic!("{other:?}"),
        };
        let made = key(keyed.access());
        assert_eq!(key(keyed.access()), made, "again");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{made}\n"),
            "to be read by people"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let permissions = fs::metadata(&path).unwrap().permissions();
            assert_eq!(permissions.mode() & 0o777, 0o600, "by its owner only");
        }
        fs::write(&path, "nothing").unwrap();
        let wrong = keyed.access().unwrap_err().to_string();
        assert!(wrong.contains("key: a key is ols_"), "{wrong}");
    }

    #[test]
    fn sources_are_read_from_their_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sources");
        let answering = |sources| Answering {
            listen: LISTEN,
            key: None,
            sources,
        };
        assert!(answering(None).sources().unwrap().is_empty());
        let named = answering(Some(path.clone()));
        let refused = || named.sources().unwrap_err().to_string();
        assert!(refused().contains("sources: "), "there is none");
        for (text, why) in [
            ("[]", "sources: "),
            (
                r#"{"Goods": {"postgres": "postgres://u@h", "table": "t"}}"#,
                "Goods: an index name is",
            ),
        ] {
            fs::write(&path, text).unwrap();
            let wrong = refused();
            assert!(wrong.contains(why), "{wrong}");
        }
        fs::write(
            &path,
            r#"{"goods": {"postgres": "postgres://u@h", "table": "t"}}"#,
        )
        .unwrap();
        let sources = named.sources().unwrap();
        let tables: Vec<_> = sources
            .iter()
            .map(|(index, source)| (index.as_str(), source.table()))
            .collect();
        assert_eq!(tables, [("goods", "t")]);
    }
}
