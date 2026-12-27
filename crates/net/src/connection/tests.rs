use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_client::{Reach as _, Request};
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_raft::{Member, NodeId, Settings, Transport as _};

use super::{Channel, DIAL_TIMEOUT, Post, REDIAL, resting};
use crate::Endpoint;
use crate::Store;

const LOOPBACK: &str = "127.0.0.1:0";

fn secret(id: u8) -> NodeSecret {
    NodeSecret::from_seed([id; 32])
}

/// A node that trusts no other: it turns down whatever another posts.
fn alone() -> (Store, crate::Server, oleaph_raft::Peer, tempfile::TempDir) {
    let member = Member::new(NodeId::new(1), secret(1));
    let trusted = BTreeMap::from([(NodeId::new(1), secret(1).public_key(KeyPurpose::Transport))]);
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
    let (_socket, cramped) = crate::socket::bound(addr).unwrap();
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
