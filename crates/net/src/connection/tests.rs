use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{Mismatch, Reach as _, Request};
use oleaph_crypto::NodeSecret;
use oleaph_raft::{Member, NodeId, Settings, Transport as _};
use oleaph_release::Speech;
use quinn::crypto::rustls::QuicServerConfig;

use super::losses::Tolerant;
use super::{Channel, DIAL_TIMEOUT, Post, REDIAL, resting};
use crate::Endpoint;
use crate::Store;
use crate::roster::{Roster, Strangers};
use crate::tls::{Identity, agreed};

const LOOPBACK: &str = "127.0.0.1:0";

fn secret(id: u8) -> NodeSecret {
    NodeSecret::from_seed([id; 32])
}

/// A node that trusts no other: it turns down whatever another posts.
fn alone() -> (Store, crate::Server, oleaph_raft::Peer, tempfile::TempDir) {
    let member = Member::new(NodeId::new(1), secret(1));
    let trusted = BTreeMap::from([(NodeId::new(1), secret(1).transport_key())]);
    let endpoint = Endpoint::bind(LOOPBACK.parse().unwrap(), member.secret(), trusted).unwrap();
    let peer = member.peer(endpoint.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let located = member.at(peer.addr());
    let store = Store::open(
        located,
        dir.path(),
        Settings::default(),
        endpoint.transport(),
    )
    .unwrap();
    let server = endpoint.serve(store.inbox()).unwrap();
    (store, server, peer, dir)
}

#[tokio::test]
async fn an_endpoint_tells_whether_its_socket_is_cramped() {
    let addr = LOOPBACK.parse().unwrap();
    let endpoint = Endpoint::bind(addr, &secret(1), BTreeMap::new()).unwrap();
    let (_socket, cramped) = crate::endpoint::socket::bound(addr).unwrap();
    assert_eq!(endpoint.cramped(), cramped);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_its_peer_turned_down_waits_before_it_shakes_hands_again() {
    let (store, server, peer, _dir) = alone();
    let stranger = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let mut link = stranger.transport().connect(NodeId::new(1), &peer);
    let deadline = Duration::from_secs(2);
    // What it writes first may go out before the peer turns it down: then
    // the next post fails, once the peer closed the connection.
    let first = link
        .posted(Post::Bytes(Channel::Raft, b"mail"), deadline)
        .await;
    let posted = match link.connection.clone() {
        None => first,
        Some(open) => {
            let closed = tokio::time::timeout(Duration::from_secs(30), open.closed()).await;
            assert!(closed.is_ok(), "the peer turns the link down");
            link.posted(Post::Bytes(Channel::Raft, b"mail"), deadline)
                .await
        }
    };
    let turned_down = posted.map_err(|error| error.kind()).unwrap_err();
    assert_ne!(turned_down, io::ErrorKind::NotConnected, "it tried");
    let resting = link
        .posted(Post::Bytes(Channel::Raft, b"mail"), deadline)
        .await;
    assert_eq!(
        resting.map_err(|error| error.kind()),
        Err(io::ErrorKind::NotConnected),
        "it does not shake hands again at once"
    );
    // A while later, as if the post failed that long ago.
    link.broke = link.broke.and_then(|broke| broke.checked_sub(REDIAL));
    let again = link
        .posted(Post::Bytes(Channel::Raft, b"mail"), deadline)
        .await;
    assert_ne!(
        again.map_err(|error| error.kind()),
        Err(io::ErrorKind::NotConnected),
        "it tries again after a while"
    );
    drop(server);
    store.shutdown().unwrap();
}

#[tokio::test]
async fn a_link_to_a_peer_that_does_not_answer_soon_shakes_hands_anew() {
    // As a peer that is starting up: bound, and not read yet.
    let silent = std::net::UdpSocket::bind(LOOPBACK).unwrap();
    let starting = Member::new(NodeId::new(1), secret(1)).peer(silent.local_addr().unwrap());
    let own = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let mut link = own.transport().connect(NodeId::new(1), &starting);
    let long = Duration::from_secs(20);
    for time in ["first", "next"] {
        let post = link.posted(Post::Bytes(Channel::Raft, b"mail"), long);
        let posted = tokio::time::timeout(Duration::from_millis(2_500), post).await;
        let kind = posted
            .expect("it gives up soon")
            .map_err(|error| error.kind());
        assert_eq!(
            kind,
            Err(io::ErrorKind::TimedOut),
            "it tried the {time} time"
        );
    }
}

#[tokio::test]
async fn a_request_to_a_machine_that_drops_every_packet_gives_up_soon() {
    // Bound and never read, so that nothing comes back, not even a refusal.
    let silent = std::net::UdpSocket::bind(LOOPBACK).unwrap();
    let gone = Member::new(NodeId::new(1), secret(1)).peer(silent.local_addr().unwrap());
    let client = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let quic = client.transport();
    let asked = quic.reach(NodeId::new(1), &gone, &Request::Map);
    let answer = tokio::time::timeout(DIAL_TIMEOUT * 2, asked).await;
    let kind = answer.unwrap().map(drop).map_err(|error| error.kind());
    assert_eq!(kind, Err(io::ErrorKind::NotConnected), "it was never sent");
}

#[tokio::test]
async fn a_node_a_request_did_not_wait_for_is_connected_to_all_the_same() {
    let (store, server, peer, _dir) = alone();
    let client = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let quic = client.transport();
    let asked = quic.reach(NodeId::new(1), &peer, &Request::Map);
    let given_up = tokio::time::timeout(Duration::ZERO, asked).await;
    assert!(given_up.is_err(), "it shakes hands yet");
    let connected = async {
        while quic.kept_connections() == 0 {
            tokio::task::yield_now().await;
        }
    };
    let connected = tokio::time::timeout(DIAL_TIMEOUT * 2, connected).await;
    assert!(connected.is_ok(), "for the next request");
    drop(server);
    store.shutdown().unwrap();
}

/// Asks the node at `peer` for its map, as the holder of `secret(9)`: what
/// keeps the two from talking, and whether the node got the request.
async fn turned(peer: &oleaph_raft::Peer) -> (Option<Mismatch>, io::ErrorKind) {
    let client = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let asked = client.transport();
    let error = asked.reach(NodeId::new(1), peer, &Request::Map).await;
    let error = error.unwrap_err();
    (Mismatch::of(&error), error.kind())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_told_that_a_key_is_wrong() {
    let (store, server, peer, _dir) = alone();
    let unsent = io::ErrorKind::NotConnected;
    assert_eq!(turned(&peer).await, (Some(Mismatch::Stranger), unsent));
    let other = secret(2).transport_key();
    let impostor = oleaph_raft::Peer::new(peer.addr(), other);
    assert_eq!(turned(&impostor).await, (Some(Mismatch::Impostor), unsent));
    drop(server);
    store.shutdown().unwrap();
}

/// A node that speaks what `names` are, the best first, which answers whoever asks what no
/// client can read, and reads nothing itself.
fn foreign(names: &[&str], store: &Store) -> oleaph_raft::Peer {
    let known = vec![secret(9).transport_key()];
    let strangers = Strangers::TurnedAway;
    let memberships = store.inbox().memberships();
    let roster = Roster::new(BTreeMap::new(), memberships, None, (known, strangers));
    let mut tls = Identity::new(&secret(1))
        .unwrap()
        .server(Arc::new(roster))
        .unwrap();
    tls.alpn_protocols = names.iter().map(|name| name.as_bytes().to_vec()).collect();
    let crypto = QuicServerConfig::try_from(tls).unwrap();
    let own = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(1), BTreeMap::new()).unwrap();
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let _kept = config.transport_config(own.transport().transport);
    let endpoint = quinn::Endpoint::server(config, LOOPBACK.parse().unwrap()).unwrap();
    let addr = endpoint.local_addr().unwrap();
    drop(tokio::spawn(async move {
        let connection = endpoint.accept().await?.await.ok()?;
        let (mut send, _recv) = connection.accept_bi().await.ok()?;
        send.write_all(&[u8::MAX]).await.ok()?;
        send.finish().ok()?;
        Some(connection.closed().await)
    }));
    Member::new(NodeId::new(1), secret(1)).peer(addr)
}

//= docs/install.md#which-versions-go-together
//# Clients have a version of their own for what they say, and talk to every
//# node that knows it, whatever the version of the node.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_told_that_a_node_is_of_another_release() {
    let (store, server, _peer, _dir) = alone();
    let release = Some(Mismatch::Release);
    let other = foreign(&["oleaph/9999.0/", "oleaph-client/9999"], &store);
    let unsent = io::ErrorKind::NotConnected;
    assert_eq!(turned(&other).await, (release, unsent), "by its name");
    let nodes = foreign(Speech::Nodes.names(), &store);
    assert_eq!(turned(&nodes).await, (release, unsent), "as nodes talk");
    let newer = ["oleaph/9999.0/", "oleaph-client/9999"];
    let unread = foreign(&[&newer, Speech::Clients.names()].concat(), &store);
    let sent = io::ErrorKind::InvalidData;
    assert_eq!(turned(&unread).await, (release, sent), "by its answer");
    drop(server);
    store.shutdown().unwrap();
}

//= docs/install.md#which-versions-go-together
//# Nodes talk to each other only if the first two numbers of their versions are
//# the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nodes_talk_as_both_their_releases_do() {
    let (store, server, _peer, _dir) = alone();
    let own = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let meet = async |names: &[&str]| {
        let peer = foreign(names, &store);
        let mut link = own.transport().connect(NodeId::new(1), &peer);
        let met = link.connection().await;
        met.map(|open| agreed(&open))
            .map_err(|error| Mismatch::of(&error))
    };
    let newer = "oleaph/9999.0/";
    let both = [&[newer], Speech::Nodes.names()].concat();
    assert_eq!(meet(&both).await, Ok(Some(Speech::Nodes)), "one after");
    let apart = [&[newer], Speech::Clients.names()].concat();
    assert_eq!(meet(&apart).await, Err(Some(Mismatch::Release)));
    drop(server);
    store.shutdown().unwrap();
}

#[test]
fn what_nodes_say_is_not_said_as_a_client() {
    for (channel, speech) in [
        (Channel::Client, Speech::Clients),
        (Channel::Introduced, Speech::Clients),
        (Channel::Letter, Speech::Clients),
        (Channel::Raft, Speech::Nodes),
        (Channel::Meta, Speech::Nodes),
        (Channel::Bft, Speech::Nodes),
        (Channel::Steer, Speech::Nodes),
        (Channel::Publish, Speech::Nodes),
        (Channel::Copy, Speech::Nodes),
        (Channel::Logs, Speech::Nodes),
    ] {
        let said = [channel.tag(), 7];
        for heard in Speech::ALL {
            let split = (heard == speech).then_some((channel, &said[1..]));
            assert_eq!(Channel::split(heard, &said), split, "{channel:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_burst_goes_out_before_its_peer_read_any_of_it() {
    let (store, server, _peer, _dir) = alone();
    let peer = foreign(Speech::Nodes.names(), &store);
    let known = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let mut link = known.transport().connect(NodeId::new(1), &peer);
    let connection = link.connection().await.unwrap();
    let sent = async {
        let mut burst = connection.open_uni().await.unwrap();
        burst.write_all(&vec![0; 16 << 20]).await.unwrap();
        burst.finish().unwrap();
        burst.stopped().await.unwrap()
    };
    let came = tokio::time::timeout(Duration::from_secs(20), sent).await;
    drop(server);
    store.shutdown().unwrap();
    assert_eq!(came, Ok(None), "all of it came");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_sends_faster_as_all_of_it_comes() {
    let (store, server, _peer, _dir) = alone();
    let peer = foreign(Speech::Nodes.names(), &store);
    let known = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let mut quic = known.transport();
    let mut slow = quinn::TransportConfig::default();
    let _slow = slow.congestion_controller_factory(Arc::new(Tolerant::new(12_000)));
    quic.transport = Arc::new(slow);
    let mut link = quic.connect(NodeId::new(1), &peer);
    let connection = link.connection().await.unwrap();
    let mut mail = connection.open_uni().await.unwrap();
    mail.write_all(&vec![0; 1 << 20]).await.unwrap();
    mail.finish().unwrap();
    let came = tokio::time::timeout(Duration::from_secs(20), mail.stopped()).await;
    let window = connection.stats().path.cwnd;
    drop(server);
    store.shutdown().unwrap();
    assert!(matches!(came, Ok(Ok(None))), "all of it came");
    assert!(window > 24_000, "{window} bytes at a time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_a_request_failed_on_is_kept_no_longer() {
    let (store, server, peer, _dir) = alone();
    let stranger = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let quic = stranger.transport();
    let asked = quic.reach(NodeId::new(1), &peer, &Request::Map).await;
    assert!(asked.is_err(), "turned down: {asked:?}");
    assert_eq!(quic.kept_connections(), 0);
    drop(server);
    store.shutdown().unwrap();
}

#[test]
fn a_link_waits_until_a_whole_redial_passed() {
    assert!(!resting(None), "nothing failed");
    assert!(resting(Some(Duration::ZERO)), "it just failed");
    let almost = REDIAL.checked_sub(Duration::from_nanos(1)).unwrap();
    assert!(resting(Some(almost)), "not quite a while later");
    assert!(!resting(Some(REDIAL)), "a while later");
}

#[test]
fn a_request_is_given_time_by_its_length() {
    assert_eq!(super::travel(0), Duration::ZERO, "none");
    assert_eq!(
        super::travel(1_000_000),
        Duration::from_secs(8),
        "a megabyte"
    );
}
