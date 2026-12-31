//! A cluster joined.

use std::path::{Path, PathBuf};

use oleaph_crypto::KeyPurpose;
use oleaph_join::secret::SecretFile;
use oleaph_join::{Entry, peer, resolve};
use oleaph_meta::SpaceName;

use crate::failure::{Code, Failure};
use crate::link::Link;
use crate::space::Space;

/// The public key a node lets the client whose secret is in `dir` in by.
///
/// # Errors
///
/// When the secret can be neither read nor made.
pub fn client_key(dir: &Path) -> Result<String, Failure> {
    SecretFile::of_node(dir)
        .load_or_create()
        .map(|(secret, _)| secret.public_key(KeyPurpose::Transport).to_string())
        .map_err(|error| Failure::new(Code::Io, &error))
}

/// A cluster joined, until it is left: what is under way finishes first.
#[derive(Debug, Clone)]
pub struct Cluster {
    link: Link,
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
                let wrong = || {
                    let why = format!(
                        "`{text}` is not a peer: a peer is `<id>=<addr>,<key>`, \
                         as `1=10.0.0.1:7000,ed25519:…`, with the node's key as `oleaph key` prints it"
                    );
                    Failure::new(Code::InvalidArgument, &why)
                };
                peer(text).ok_or_else(wrong)
            })
            .collect::<Result<_, _>>()?;
        let (endpoint, client) = Entry::new(dir, peers, charters).join().await?;
        Ok(Self {
            link: Link::new(endpoint, client),
        })
    }

    /// The space named `name`.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or no charter given leads to it.
    pub fn space(
        &self,
        name: String,
    ) -> impl Future<Output = Result<Space, Failure>> + Send + use<> {
        let (link, joined) = (self.link.clone(), self.link.joined());
        async move {
            let name: SpaceName = name
                .parse()
                .map_err(|error| Failure::new(Code::InvalidArgument, &error))?;
            let id = resolve(joined?.client(), &name).await?;
            Ok(Space::new(link, id))
        }
    }

    /// Leaves the cluster once what is under way is done: later calls fail
    /// as `closed`. Whether it was joined until now.
    #[expect(clippy::must_use_candidate, reason = "leaving is what it is for")]
    pub fn leave(&self) -> bool {
        self.link.cut()
    }
}
