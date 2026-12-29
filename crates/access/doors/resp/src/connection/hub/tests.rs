use std::sync::Arc;

use oleaph_doors::listening::{Ears, Heard, MOST_WAITING};

use super::{Hub, Said};
use crate::command::Listened;
use crate::pattern::Pattern;

fn message(channel: &str, message: &str) -> Heard<Said> {
    Heard::Message(Said::Message {
        channel: Arc::from(channel.as_bytes()),
        message: Arc::from(message.as_bytes()),
    })
}

#[test]
fn a_message_reaches_each_listener_of_its_channel_and_patterns() {
    let hub = Hub::default();
    let (one, mut first) = Ears::new();
    let (two, mut second) = Ears::new();
    hub.listen(1, Listened::Channel, b"news", &one);
    hub.listen(2, Listened::Channel, b"news", &two);
    hub.listen(2, Listened::Pattern, b"n*", &two);
    hub.listen(2, Listened::Pattern, b"x*", &two);
    assert_eq!(
        hub.publish(b"news", b"hi"),
        3,
        "two by name, one by pattern"
    );
    assert_eq!(first.ready(), Some(message("news", "hi")), "first");
    assert_eq!(first.ready(), None, "once");
    assert_eq!(second.ready(), Some(message("news", "hi")), "by name");
    assert_eq!(
        second.ready(),
        Some(Heard::Message(Said::Matched {
            pattern: Arc::from(&b"n*"[..]),
            channel: Arc::from(&b"news"[..]),
            message: Arc::from(&b"hi"[..]),
        })),
        "by pattern"
    );
    assert_eq!(hub.publish(b"other", b"hi"), 0, "no one listens");
    assert_eq!(second.ready(), None, "nothing more");
}

#[test]
fn the_hub_tells_who_listens() {
    let hub = Hub::default();
    let (inbox, _ears) = Ears::new();
    hub.listen(1, Listened::Channel, b"b", &inbox);
    hub.listen(1, Listened::Channel, b"a", &inbox);
    hub.listen(2, Listened::Channel, b"a", &inbox);
    hub.listen(1, Listened::Pattern, b"*", &inbox);
    assert_eq!(
        hub.channels(None),
        vec![b"a".to_vec(), b"b".to_vec()],
        "all"
    );
    assert_eq!(
        hub.channels(Some(&Pattern::new(b"b"))),
        vec![b"b".to_vec()],
        "matched"
    );
    assert_eq!((hub.listening(b"a"), hub.listening(b"c")), (2, 0), "counts");
    assert_eq!(hub.patterns(), 1, "patterns");
    hub.ignore(1, Listened::Channel, b"a");
    hub.ignore(1, Listened::Channel, b"b");
    hub.ignore(1, Listened::Pattern, b"*");
    assert_eq!(hub.channels(None), vec![b"a".to_vec()], "one left");
    assert_eq!((hub.listening(b"a"), hub.patterns()), (1, 0), "ignored");
    hub.forget(2);
    assert_eq!(hub.channels(None), Vec::<Vec<u8>>::new(), "forgotten");
}

#[test]
fn a_listener_too_far_behind_is_cut_off() {
    let hub = Hub::default();
    let (inbox, mut ears) = Ears::new();
    hub.listen(1, Listened::Channel, b"c", &inbox);
    let half = vec![0_u8; MOST_WAITING >> 1];
    assert_eq!(hub.publish(b"c", &half), 1, "first");
    assert_eq!(hub.publish(b"c", &half), 0, "past the most");
    assert!(
        matches!(ears.ready(), Some(Heard::Message(_))),
        "first heard"
    );
    assert_eq!(ears.ready(), Some(Heard::Cut), "then cut");
    assert_eq!(hub.listening(b"c"), 0, "forgotten");
}

#[test]
fn a_listener_that_reads_keeps_up() {
    let hub = Hub::default();
    let (inbox, mut ears) = Ears::new();
    hub.listen(1, Listened::Channel, b"c", &inbox);
    let half = vec![0_u8; MOST_WAITING >> 1];
    for _ in 0..4 {
        assert_eq!(hub.publish(b"c", &half), 1, "sent");
        assert!(matches!(ears.ready(), Some(Heard::Message(_))), "heard");
    }
}

#[test]
fn a_listener_gone_is_forgotten() {
    let hub = Hub::default();
    let (inbox, ears) = Ears::new();
    hub.listen(1, Listened::Pattern, b"*", &inbox);
    drop(ears);
    assert_eq!(hub.publish(b"c", b"m"), 0, "nobody");
    assert_eq!(hub.patterns(), 0, "forgotten");
}

#[tokio::test]
async fn ears_wait_for_what_comes() {
    let hub = Hub::default();
    let (inbox, mut ears) = Ears::new();
    hub.listen(1, Listened::Channel, b"c", &inbox);
    let waiting = tokio::spawn(async move { ears.next().await });
    tokio::task::yield_now().await;
    assert_eq!(hub.publish(b"c", b"m"), 1, "published");
    assert_eq!(waiting.await.ok(), Some(message("c", "m")), "heard");
}

#[test]
fn a_listener_may_fall_exactly_as_far_behind_as_the_most() {
    let hub = Hub::default();
    let (inbox, mut ears) = Ears::new();
    hub.listen(1, Listened::Channel, b"c", &inbox);
    // With its channel's one byte, the message is exactly the most.
    let most = vec![0_u8; MOST_WAITING.saturating_sub(1)];
    assert_eq!(hub.publish(b"c", &most), 1, "at the most");
    assert_eq!(hub.publish(b"c", b""), 0, "past it");
    assert!(matches!(ears.ready(), Some(Heard::Message(_))), "heard");
    assert_eq!(ears.ready(), Some(Heard::Cut), "then cut");
}
