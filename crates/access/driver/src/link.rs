//! What reaches a cluster, until it is cut.

pub(crate) mod asker;
pub(crate) mod kept;
pub(crate) mod near;
pub(crate) mod told;

use std::sync::{Arc, OnceLock, Weak};

use oleaph_sdk::{Db, Raw};
use oleaph_shard::SpaceId;
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::failure::{Code, Failure};
use crate::ground::{self, Endpoint};
use crate::link::asker::{Names, Reached};
use crate::link::kept::Kept;
use crate::link::near::Near;

/// What a cluster is reached through: the client, the endpoint it has its
/// connections on, and the names its queries have read.
#[derive(Debug)]
pub(crate) struct Joined {
    client: Reached,
    names: Names,
    /// What keeps the answers that somebody follows, while anybody does.
    kept: Mutex<Weak<Kept>>,
    /// The copies of what the program reads, once it asks for any, and how many
    /// bytes of them there is room for.
    near: OnceLock<Near>,
    room: usize,
    _endpoint: Option<Endpoint>,
}

impl Joined {
    pub(crate) const fn client(&self) -> &Reached {
        &self.client
    }

    /// The names its queries have read.
    pub(crate) const fn names(&self) -> &Names {
        &self.names
    }

    /// What keeps the answers that somebody follows: one for all who do. It is
    /// to be called on Tokio's threads.
    pub(crate) fn kept(&self) -> Result<Arc<Kept>, Failure> {
        let mut held = self.kept.lock();
        if let Some(kept) = held.upgrade() {
            return Ok(kept);
        }
        let kept = Arc::new(Kept::new(&self.client, self.names.clone())?);
        if ground::GOES_ON {
            *held = Arc::downgrade(&kept);
        }
        drop(held);
        Ok(kept)
    }

    /// The copies of what the program reads. It is to be called on Tokio's
    /// threads.
    pub(crate) fn near(&self) -> Result<&Near, Failure> {
        if let Some(near) = self.near.get() {
            return Ok(near);
        }
        let near = Near::new(&self.client, self.room)?;
        Ok(self.near.get_or_init(|| near))
    }

    /// The same, if there are any.
    pub(crate) fn copies(&self) -> Option<&Near> {
        self.near.get()
    }

    /// Notes that the program wrote `keys` of `space`, as far as it knows: it is
    /// to read what it wrote.
    pub(crate) fn wrote(&self, space: SpaceId, keys: &[Raw]) {
        if let Some(near) = self.copies() {
            near.forget(space, keys);
        }
    }

    /// What a call `came` to, as [`Failure::explained`] says why it failed.
    pub(crate) async fn explained<T>(&self, came: Result<T, Failure>) -> Result<T, Failure> {
        match came {
            Ok(came) => Ok(came),
            Err(failure) => Err(failure.explained(&self.client).await),
        }
    }

    /// What reads and writes typed maps through it.
    pub(crate) const fn db(&self) -> Db<'_, Reached> {
        Db::new(&self.client)
    }
}

/// The way to a cluster, shared by all that was opened through it, until it
/// is cut for all of them.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    joined: watch::Sender<Option<Arc<Joined>>>,
}

impl Link {
    /// Through `client` on `endpoint`, with room for `room` bytes of copies.
    pub(crate) fn new(
        endpoint: Option<Endpoint>,
        (client, names): (Reached, Names),
        room: usize,
    ) -> Self {
        let joined = Joined {
            client,
            names,
            kept: Mutex::default(),
            near: OnceLock::new(),
            room,
            _endpoint: endpoint,
        };
        Self {
            joined: watch::Sender::new(Some(Arc::new(joined))),
        }
    }

    /// What a call goes through, which cutting the link later leaves it.
    pub(crate) fn joined(&self) -> Result<Arc<Joined>, Failure> {
        let joined = self.joined.borrow().clone();
        joined.ok_or_else(Self::left)
    }

    /// Whether `other` is a share of the same.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        self.joined.same_channel(&other.joined)
    }

    /// Returns once it is cut: how what goes on until then fails.
    pub(crate) async fn closed(&self) -> Failure {
        let mut joined = self.joined.subscribe();
        // It ends as well once all that can cut it is gone.
        drop(joined.wait_for(Option::is_none).await);
        Self::left()
    }

    fn left() -> Failure {
        Failure::new(Code::Closed, &"the client was closed")
    }

    /// Fails later calls as `closed`. Whether it was whole until now.
    pub(crate) fn cut(&self) -> bool {
        self.joined.send_replace(None).is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_client::Client;
    use oleaph_crypto::NodeSecret;
    use oleaph_net::{Endpoint, Store, Wall};
    use oleaph_raft::{Member, NodeId, Settings};

    use super::{Arc, Link, Names};
    use crate::failure::{Code, Failure};
    use crate::ground::Way;

    fn bound(secret: &NodeSecret) -> Endpoint {
        Endpoint::bind("127.0.0.1:0".parse().unwrap(), secret, BTreeMap::new()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_call_none_answered_says_what_keeps_the_nodes_from_it() {
        // A node that no one told of the client.
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let endpoint = bound(member.secret());
        let peer = member.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(peer.addr());
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();

        let own = bound(&NodeSecret::from_seed([2; 32]));
        let entry = BTreeMap::from([(NodeId::new(1), peer)]);
        let client = Client::new(Way::Far(own.transport()), Wall::default(), entry, 1);
        let joined = Link::new(Some(own), (Arc::new(client), Names::own()), 0)
            .joined()
            .unwrap();
        let code = async |code| {
            let failed = Failure::new(code, &"why");
            joined
                .explained::<()>(Err(failed))
                .await
                .unwrap_err()
                .code()
        };
        assert_eq!(code(Code::Unavailable).await, "unauthenticated");
        assert_eq!(code(Code::Conflict).await, "conflict", "it was answered");
        assert_eq!(joined.explained(Ok(3)).await, Ok(3));
        drop(server);
        store.shutdown().unwrap();
        drop(dir);

        // It is gone: nothing tells why.
        assert_eq!(code(Code::Unavailable).await, "unavailable");
    }
}
