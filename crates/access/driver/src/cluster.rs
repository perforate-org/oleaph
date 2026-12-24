//! A cluster joined.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::Client;
use oleaph_crypto::KeyPurpose;
use oleaph_join::{Entry, peer, resolve, secret};
use oleaph_meta::NamespaceName;
use oleaph_net::{Endpoint, Quic, Wall};
use oleaph_query::Known;
use oleaph_sdk::Db;
use parking_lot::Mutex;

use crate::failure::{Code, Failure};
use crate::namespace::Namespace;

/// The public key a node lets the client whose secret is in `dir` in by.
///
/// # Errors
///
/// When the secret can be neither read nor made.
pub fn client_key(dir: &Path) -> Result<String, Failure> {
    secret::load_or_create(dir)
        .map(|(secret, _)| secret.public_key(KeyPurpose::Transport).to_string())
        .map_err(|error| Failure::new(Code::Io, &error))
}

/// What a cluster is reached through: the client, the endpoint it has its
/// connections on, and the names its queries have read.
#[derive(Debug)]
pub(crate) struct Joined {
    client: Client<Quic, Wall>,
    known: Arc<Known>,
    _endpoint: Endpoint,
}

impl Joined {
    pub(crate) const fn client(&self) -> &Client<Quic, Wall> {
        &self.client
    }

    /// The names its queries have read.
    pub(crate) fn known(&self) -> Arc<Known> {
        Arc::clone(&self.known)
    }

    /// What reads and writes typed maps through it.
    pub(crate) const fn db(&self) -> Db<'_, Client<Quic, Wall>> {
        Db::new(&self.client)
    }
}

/// A cluster joined, until it is left: what is under way finishes first.
#[derive(Debug, Clone)]
pub struct Cluster {
    joined: Arc<Mutex<Option<Arc<Joined>>>>,
}

impl Cluster {
    /// Joins a cluster as the client whose secret is in `dir`, asking
    /// `peers`, each `<id>=<addr>,<key>`, first, and believing the charters
    /// in the files `charters`.
    ///
    /// # Errors
    ///
    /// When a peer or a charter does not read, or no socket opens.
    pub async fn join(
        dir: PathBuf,
        peers: Vec<String>,
        charters: Vec<PathBuf>,
    ) -> Result<Self, Failure> {
        let peers = peers
            .iter()
            .map(|text| {
                let wrong = || Failure::new(Code::Invalid, &format!("{text}: not a peer"));
                peer(text).ok_or_else(wrong)
            })
            .collect::<Result<_, _>>()?;
        let (endpoint, client) = Entry::new(dir, peers, charters).join().await?;
        let joined = Joined {
            client,
            known: Arc::default(),
            _endpoint: endpoint,
        };
        Ok(Self {
            joined: Arc::new(Mutex::new(Some(Arc::new(joined)))),
        })
    }

    /// The namespace named `name`.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or no charter given leads to it.
    pub fn namespace(
        &self,
        name: String,
    ) -> impl Future<Output = Result<Namespace, Failure>> + Send + use<> {
        let (cluster, joined) = (self.clone(), self.joined());
        async move {
            let name: NamespaceName = name
                .parse()
                .map_err(|error| Failure::new(Code::Invalid, &error))?;
            let id = resolve(joined?.client(), &name).await?;
            Ok(Namespace::new(cluster, id))
        }
    }

    /// Leaves the cluster once what is under way is done: later calls fail
    /// as `closed`. Whether it was joined until now.
    #[expect(clippy::must_use_candidate, reason = "leaving is what it is for")]
    pub fn leave(&self) -> bool {
        self.joined.lock().take().is_some()
    }

    pub(crate) fn joined(&self) -> Result<Arc<Joined>, Failure> {
        let joined = self.joined.lock().clone();
        joined.ok_or_else(|| Failure::new(Code::Closed, &"the client was closed"))
    }
}
