//! Joining by a URL, over real connections on the loopback interface.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;

use oleaph_client::{Mismatch, Unheard};
use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
use oleaph_join::secret::SecretText;
use oleaph_join::{ClusterUrl, Error, HostPort, Identity, Visit};
use oleaph_net::{Endpoint, Server, Store};
use oleaph_raft::{Member, NodeId, Peer, Settings};
use oleaph_shard::Shard;
use tempfile::TempDir;

/// A node that lets one client in.
struct Node {
    store: Store,
    peer: Peer,
    dir: TempDir,
    _server: Server,
}

impl Node {
    /// One that holds no shard yet, to tell of.
    fn empty(client: &Identity) -> Self {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let endpoint = Endpoint::bind(anywhere(), member.secret(), [].into())
            .unwrap()
            .with_clients(vec![client.key().unwrap()]);
        let peer = member.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            member.at(peer.addr()),
            dir.path(),
            Settings::default(),
            endpoint.transport(),
        )
        .unwrap();
        Self {
            _server: endpoint.serve(store.inbox()).unwrap(),
            store,
            peer,
            dir,
        }
    }

    /// One that founded a cluster, and leads it.
    async fn founded(client: &Identity) -> Self {
        let node = Self::empty(client);
        node.found();
        let visit = Visit::new(client.clone(), Some(node.url()), Vec::new());
        let _joined = visit.join().await.unwrap();
        node
    }

    fn found(&self) {
        let me = [(NodeId::new(1), self.peer.clone())];
        self.store.found(me.to_vec()).unwrap();
    }

    fn id(&self) -> Principal {
        Principal::of(self.peer.key().key())
    }

    fn url(&self) -> ClusterUrl {
        ClusterUrl::of_node(self.id(), HostPort::from(self.peer.addr()))
    }

    /// A charter that names it the only member of a shard of `ledger`.
    fn charter(&self) -> PathBuf {
        let path = self.dir.path().join("charter");
        let vote = NodeSecret::from_seed([1; 32]).public_key(KeyPurpose::Enrolment);
        let (addr, key) = (self.peer.addr(), self.peer.key());
        let text = format!("shard 40\nspace 7 ledger\nmember 1 {addr} {key} {vote} alice\n");
        fs::write(&path, text).unwrap();
        path
    }
}

fn anywhere() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn someone() -> Identity {
    Identity::Text(SecretText::draw().unwrap())
}

/// Why `client` does not join at `url`.
async fn refused(client: &Identity, url: &str) -> Error {
    let visit = Visit::new(client.clone(), Some(url.parse().unwrap()), Vec::new());
    visit.join().await.map(|_| ()).unwrap_err()
}

const fn mismatch(error: &Error) -> Option<Mismatch> {
    let Error::Unreached(Unheard::Mismatched { why, .. }) = error else {
        return None;
    };
    Some(*why)
}

#[tokio::test]
async fn a_client_enters_by_a_url_as_the_text_or_the_directory_says() {
    let kept = tempfile::tempdir().unwrap();
    for client in [someone(), Identity::Dir(kept.path().join("client"))] {
        let node = Node::founded(&client).await;
        let visit = Visit::new(client.clone(), Some(node.url()), Vec::new());
        let (_endpoint, joined) = visit.join().await.unwrap();
        assert_eq!(joined.shards(), [Shard::first()], "{client:?}");
        let known = joined.peer(NodeId::new(1));
        assert_eq!(known, Some(node.peer.clone()), "by its number: {client:?}");
    }
}

#[tokio::test]
async fn a_node_is_asked_again_until_it_can_tell() {
    let client = someone();
    let node = Node::empty(&client);
    let visit = Visit::new(client, Some(node.url()), Vec::new());
    let (joined, ()) = tokio::join!(visit.join(), async {
        // Once the client was let in, and told nothing.
        tokio::task::yield_now().await;
        node.found();
    });
    assert_eq!(joined.unwrap().1.shards(), [Shard::first()]);
}

#[tokio::test]
async fn one_node_that_is_there_is_enough() {
    let client = someone();
    let node = Node::founded(&client).await;
    let (id, addr) = (node.id(), node.peer.addr());
    let other = Principal::of(client.key().unwrap().key());
    let url = format!("oleaph://{id}@nowhere.invalid:1,{other}@{addr},{id}@{addr}/games");
    let visit = Visit::new(client, Some(url.parse().unwrap()), Vec::new());
    let (_endpoint, joined) = visit.join().await.unwrap();
    assert_eq!(joined.shards(), [Shard::first()]);
}

#[tokio::test]
async fn what_keeps_a_client_out_is_told() {
    let client = someone();
    let node = Node::founded(&client).await;
    let (id, addr) = (node.id(), node.peer.addr());
    let stranger = refused(&someone(), &node.url().to_string()).await;
    assert_eq!(mismatch(&stranger), Some(Mismatch::Stranger), "{stranger}");
    let other = Principal::of(client.key().unwrap().key());
    let impostor = refused(&client, &format!("oleaph://{other}@{addr}")).await;
    assert_eq!(mismatch(&impostor), Some(Mismatch::Impostor), "{impostor}");
    let unknown = refused(&client, &format!("oleaph://{id}@nowhere.invalid:1")).await;
    let said = unknown.to_string();
    assert!(said.starts_with("nowhere.invalid:1 is not found"), "{said}");
    let nowhere = Visit::new(client, None, Vec::new()).join().await;
    assert!(matches!(nowhere, Err(Error::Nowhere)), "neither is given");
}

#[tokio::test]
async fn a_charter_is_enough_to_enter() {
    let client = someone();
    let node = Node::founded(&client).await;
    let ledger = "ledger".parse().unwrap();
    let away = format!("oleaph://{}@nowhere.invalid:1", node.id());
    let away = away.parse().unwrap();
    for (url, asked) in [
        (None, None),
        (Some(away), None),
        (Some(node.url()), Some(node.peer.clone())),
    ] {
        let visit = Visit::new(client.clone(), url, vec![node.charter()]);
        let (_endpoint, joined) = visit.join().await.unwrap();
        assert!(joined.space(&ledger).is_some(), "as the charter says");
        assert_eq!(joined.peer(NodeId::new(1)), asked, "{visit:?}");
    }
}
