use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::yield_now;
use tokio::time::{Instant, timeout};

use super::{Door, Guest, Network, PARTING, Room, SILENT, STALLED, files, widen};

const SOON: Duration = Duration::from_secs(5);

async fn door(room: &Room) -> Door {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    Door::into_room(listener, room)
}

async fn visitor(door: &Door) -> TcpStream {
    TcpStream::connect(door.listener.local_addr().unwrap())
        .await
        .unwrap()
}

/// The next guest that comes in by `door`.
async fn guest(door: &Door) -> Guest {
    timeout(SOON, door.next()).await.expect("there is room")
}

#[tokio::test]
async fn a_guest_has_the_addresses_of_both_ends() {
    let room = Room::of(1);
    let door = door(&room).await;
    let visitor = visitor(&door).await;
    let ends = guest(&door).await.ends().unwrap();
    assert_eq!(ends.client, visitor.local_addr().unwrap());
    assert_eq!(ends.server, visitor.peer_addr().unwrap());
}

#[tokio::test]
async fn the_first_byte_of_a_guest_is_seen_and_left_to_be_read() {
    let room = Room::of(2);
    let door = door(&room).await;
    let mut talker = visitor(&door).await;
    let mut guest_of_talker = guest(&door).await;
    talker.write_all(b"hello").await.unwrap();
    let first = timeout(SOON, guest_of_talker.first()).await.unwrap();
    assert_eq!(first.unwrap(), Some(b'h'));
    let mut heard = [0; 5];
    hear(&mut guest_of_talker, &mut heard).await;
    assert_eq!(&heard, b"hello");

    let mut leaver = visitor(&door).await;
    let guest_that_left = guest(&door).await;
    leaver.shutdown().await.unwrap();
    let none = timeout(SOON, guest_that_left.first()).await.unwrap();
    assert_eq!(none.unwrap(), None);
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
    let room = Room::of(2);
    let (front, back) = (door(&room).await, door(&room).await);
    let mut first = visitor(&front).await;
    let mut one = guest(&front).await;
    let mut second = visitor(&back).await;
    let mut two = guest(&back).await;

    let mut third = visitor(&front).await;
    let waiting = front.next();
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
    let mut four = guest(&front).await;
    talk(&mut four, &mut fourth).await;
}

#[tokio::test]
async fn a_guest_that_ends_what_it_says_is_heard_to_the_end() {
    let door = door(&Room::of(9)).await;
    let mut visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    assert!(guest.is_write_vectored());
    let said = [io::IoSlice::new(b"good"), io::IoSlice::new(b"bye")];
    assert_eq!(guest.write_vectored(&said).await.unwrap(), 7);
    let hearing = async move {
        let mut heard = Vec::new();
        let _length = visitor.read_to_end(&mut heard).await.unwrap();
        heard
    };
    let ended = timeout(SOON, async { tokio::join!(guest.shutdown(), hearing) });
    let (parted, heard) = ended.await.expect("it is told of the end, and leaves");
    parted.unwrap();
    assert_eq!(heard, b"goodbye");
}

#[tokio::test]
async fn a_visitor_still_talking_hears_the_last_it_is_told() {
    let door = door(&Room::of(9)).await;
    let mut visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    let refusing = async move {
        guest.write_all(b"no").await.unwrap();
        guest.shutdown().await
    };
    let talking = async move {
        let mut heard = [0; 2];
        hear(&mut visitor, &mut heard).await;
        // More than the system takes on the way.
        visitor.write_all(&vec![7; 16 << 20]).await.unwrap();
        assert_eq!(visitor.read(&mut heard).await.unwrap(), 0, "nothing more");
    };
    let (refused, ()) = timeout(SOON, async { tokio::join!(refusing, talking) })
        .await
        .expect("it leaves once it said all");
    refused.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_visitor_that_stays_is_let_go() {
    let door = door(&Room::of(9)).await;
    let _silent = visitor(&door).await;
    let mut one = guest(&door).await;
    let began = Instant::now();
    one.shutdown().await.unwrap();
    assert_eq!(
        began.elapsed().as_secs(),
        SILENT.as_secs(),
        "it said nothing"
    );
}

//= docs/protection.md#memory-for-requests
//# **A client that is refused while it is still sending** may go on for up
//# to 30 seconds, of which the node keeps nothing, so that it gets to read
//# the answer.
#[tokio::test(start_paused = true)]
async fn a_visitor_that_goes_on_and_on_is_let_go() {
    let door = door(&Room::of(9)).await;
    let mut talker = visitor(&door).await;
    let mut two = guest(&door).await;
    let began = Instant::now();
    let talking = async {
        loop {
            tokio::time::sleep(SILENT / 2).await;
            talker.write_all(b"but").await.unwrap();
        }
    };
    tokio::select! {
        parted = two.shutdown() => parted.unwrap(),
        () = talking => {}
    }
    assert_eq!(began.elapsed().as_secs(), PARTING.as_secs(), "it went on");
}

#[tokio::test]
async fn a_guest_is_local_that_comes_from_this_machine() {
    let door = door(&Room::of(9)).await;
    let _visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    assert!(guest.is_local());
    guest.origin = [192, 0, 2, 1].into();
    assert!(!guest.is_local());
}

#[tokio::test]
async fn a_guest_is_of_the_network_whose_place_it_took() {
    let room = Room::of(64);
    let door = door(&room).await;
    let _visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    assert_eq!(guest.network(), None, "of this machine");
    let network = Network::of([192, 0, 2, 1].into());
    guest.place = room.ward().place(network).unwrap();
    assert_eq!(guest.network(), network);
}

//= docs/protection.md#connections
//# **Clients that stand still are let go.**
#[tokio::test(start_paused = true)]
async fn a_guest_that_takes_nothing_of_what_it_is_sent_is_given_up() {
    let door = door(&Room::of(9)).await;
    let mut visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    let began = Instant::now();
    let more = vec![0; 1 << 20];
    let sending = async {
        loop {
            guest.write_all(&more).await?;
        }
    };
    let sent: io::Result<()> = timeout(4 * STALLED, sending).await.expect("in time");
    assert_eq!(sent.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(began.elapsed() >= STALLED, "it had that long");

    // One that takes some has as long again.
    let mut some = vec![0; 1 << 20];
    hear(&mut visitor, &mut some).await;
    // The system makes room in its own time, which is not that of the clock that stands still.
    let mut sent_more = guest.write(&more).await;
    for _ in 0..1 << 20 {
        if sent_more.is_ok() {
            break;
        }
        yield_now().await;
        sent_more = guest.write(&more).await;
    }
    assert!(sent_more.unwrap() > 0);
    let again = Instant::now();
    let pieces = [io::IoSlice::new(&more)];
    let resending = async {
        loop {
            let _length = guest.write_vectored(&pieces).await?;
        }
    };
    let resent: io::Result<()> = timeout(4 * STALLED, resending).await.expect("in time");
    assert_eq!(resent.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(again.elapsed() >= STALLED);
}

#[tokio::test]
async fn whether_a_guest_is_still_there_is_asked() {
    let door = door(&Room::of(9)).await;
    let _visitor = visitor(&door).await;
    let guest = guest(&door).await;
    assert!(socket2::SockRef::from(&guest.stream).keepalive().unwrap());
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

//= docs/protection.md#memory-for-requests
//# It may stop for 60 seconds, and what comes buys time at the pace of
//# 4 KiB a second.
//= docs/protection.md#memory-for-requests
//# Between requests a Redis or PostgreSQL client may say nothing for as
//# long as it likes.
#[tokio::test(start_paused = true)]
async fn a_guest_that_stops_amid_something_is_let_go() {
    let door = door(&Room::of(9)).await;
    let mut visitor = visitor(&door).await;
    let mut guest = guest(&door).await;
    let amid = guest.amid();
    let mut heard = [0; 8];
    let mut silence = async |seconds| {
        let reading = timeout(Duration::from_secs(seconds), guest.read(&mut heard));
        reading.await.map(|read| read.map_err(|why| why.kind()))
    };
    assert!(silence(600).await.is_err(), "between two it is waited for");

    let late = Ok(Err(io::ErrorKind::TimedOut));
    amid.begin(1);
    assert!(silence(40).await.is_err());
    visitor.write_all(b"but").await.unwrap();
    assert_eq!(silence(1).await, Ok(Ok(3)));
    assert!(
        silence(19).await.is_err(),
        "what came bought next to nothing"
    );
    assert_eq!(silence(2).await, late);

    amid.begin(2);
    assert!(silence(59).await.is_err(), "it has as long for the next");
    amid.end();
    assert!(silence(600).await.is_err());
}
