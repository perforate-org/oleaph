use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use super::{Guest, Room, files, next, widen};

const SOON: Duration = Duration::from_secs(5);

async fn door() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

async fn visitor(door: &TcpListener) -> TcpStream {
    TcpStream::connect(door.local_addr().unwrap())
        .await
        .unwrap()
}

/// The next guest that `room` takes in by `door`.
async fn guest(room: &Room, door: &TcpListener) -> Guest {
    timeout(SOON, room.next(door)).await.expect("there is room")
}

/// Reads as many bytes as `heard` holds from `from`.
async fn hear(from: &mut (impl AsyncRead + Unpin), heard: &mut [u8]) {
    let read = timeout(SOON, from.read_exact(heard)).await;
    let _length = read.expect("it was said").unwrap();
}

/// What `guest` says arrives at `visitor`, and the other way round.
async fn talk(guest: &mut Guest, visitor: &mut TcpStream) {
    let mut heard = [0; 5];
    visitor.write_all(b"hello").await.unwrap();
    hear(guest, &mut heard).await;
    assert_eq!(&heard, b"hello");
    guest.write_all(b"there").await.unwrap();
    guest.flush().await.unwrap();
    hear(visitor, &mut heard).await;
    assert_eq!(&heard, b"there");
}

#[tokio::test]
async fn one_client_too_many_is_turned_away_until_another_leaves() {
    let (room, front, back) = (Room::of(2), door().await, door().await);
    let mut first = visitor(&front).await;
    let mut one = guest(&room, &front).await;
    let mut second = visitor(&back).await;
    let mut two = guest(&room, &back).await;

    let mut third = visitor(&front).await;
    let waiting = room.next(&front);
    let turned_away = async {
        let mut rest = Vec::new();
        // The system may tell it that the connection was reset.
        let _reset = third.read_to_end(&mut rest).await;
        rest
    };
    let rest = tokio::select! {
        rest = timeout(SOON, turned_away) => rest.expect("it is told"),
        _guest = waiting => panic!("there was no room"),
    };
    assert!(rest.is_empty(), "nothing answers it");
    talk(&mut one, &mut first).await;
    talk(&mut two, &mut second).await;

    drop(one);
    let mut fourth = visitor(&front).await;
    let mut four = guest(&room, &front).await;
    talk(&mut four, &mut fourth).await;
}

#[tokio::test]
async fn a_guest_that_ends_what_it_says_is_heard_to_the_end() {
    let door = door().await;
    let mut visitor = visitor(&door).await;
    let mut guest = timeout(SOON, next(&door)).await.expect("there is room");
    assert!(guest.is_write_vectored());
    let said = [
        std::io::IoSlice::new(b"good"),
        std::io::IoSlice::new(b"bye"),
    ];
    assert_eq!(guest.write_vectored(&said).await.unwrap(), 7);
    guest.shutdown().await.unwrap();
    let mut heard = Vec::new();
    let ended = timeout(SOON, visitor.read_to_end(&mut heard)).await;
    let _length = ended.expect("it is told of the end").unwrap();
    assert_eq!(heard, b"goodbye");
}

#[tokio::test]
async fn a_guest_is_local_that_comes_from_this_machine() {
    let door = door().await;
    let visitor = visitor(&door).await;
    let mut guest = timeout(SOON, next(&door)).await.expect("there is room");
    assert!(guest.is_local());
    // Once it is gone for good, the system does not know where it was.
    visitor.set_zero_linger().unwrap();
    drop(visitor);
    let gone = timeout(SOON, guest.read_u8()).await.expect("it is told");
    assert!(gone.is_err());
    assert!(!guest.is_local());
}

#[test]
fn clients_leave_the_process_files_of_its_own() {
    assert_eq!(files::for_clients(1024), 768);
    assert_eq!(files::for_clients(5), 3);
    assert_eq!(files::for_clients(0), 0);
}

#[test]
#[cfg(unix)]
fn the_process_may_have_as_many_files_open_as_it_is_granted() {
    use rustix::process::{Resource, getrlimit};
    let files = widen();
    let limit = getrlimit(Resource::Nofile);
    let granted = limit.current.map(|most| usize::try_from(most).unwrap());
    assert_eq!(granted.unwrap_or(usize::MAX), files);
    if cfg!(target_os = "linux") {
        assert_eq!(limit.current, limit.maximum);
    }
    assert_eq!(widen(), files, "once is enough");
}
