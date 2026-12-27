//! What reaches a cluster, until it is cut.

use std::sync::Arc;

use oleaph_client::Client;
use oleaph_net::{Endpoint, Quic, Wall};
use oleaph_query::Known;
use oleaph_sdk::Db;
use parking_lot::Mutex;

use crate::failure::{Code, Failure};

/// What a cluster is reached through: the client, the endpoint it has its
/// connections on, and the names its queries have read.
#[derive(Debug)]
pub(crate) struct Joined {
    client: Arc<Client<Quic, Wall>>,
    known: Arc<Known>,
    _endpoint: Endpoint,
}

impl Joined {
    pub(crate) const fn client(&self) -> &Arc<Client<Quic, Wall>> {
        &self.client
    }

    /// The names its queries have read.
    pub(crate) fn known(&self) -> Arc<Known> {
        Arc::clone(&self.known)
    }

    /// What reads and writes typed maps through it.
    pub(crate) const fn db(&self) -> Db<'_, Arc<Client<Quic, Wall>>> {
        Db::new(&self.client)
    }
}

/// The way to a cluster, shared by all that was opened through it, until it
/// is cut for all of them.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    joined: Arc<Mutex<Option<Arc<Joined>>>>,
}

impl Link {
    pub(crate) fn new(endpoint: Endpoint, client: Client<Quic, Wall>) -> Self {
        let joined = Joined {
            client: Arc::new(client),
            known: Arc::new(Known::nothing()),
            _endpoint: endpoint,
        };
        Self {
            joined: Arc::new(Mutex::new(Some(Arc::new(joined)))),
        }
    }

    /// What a call goes through, which cutting the link later leaves it.
    pub(crate) fn joined(&self) -> Result<Arc<Joined>, Failure> {
        let joined = self.joined.lock().clone();
        joined.ok_or_else(|| Failure::new(Code::Closed, &"the client was closed"))
    }

    /// Fails later calls as `closed`. Whether it was whole until now.
    pub(crate) fn cut(&self) -> bool {
        self.joined.lock().take().is_some()
    }
}
