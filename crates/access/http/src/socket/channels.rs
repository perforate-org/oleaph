//! Who listens on which channel of an app, for a server: a message
//! published on a channel goes to each `WebSocket` that listens on it,
//! and is kept nowhere. A message reaches those who listen when it is
//! published, at most once: one that comes while none listens is gone.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Published};
use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::events::Event;
use crate::asked::Channel;

/// The most bytes of messages a connection may have waiting to be sent:
/// past them, it is cut off, so that no one who reads slowly holds up
/// those who publish. Redis's hard limit for listeners.
const MOST_WAITING: usize = 32 << 20;

/// What a connection hears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Heard {
    /// A message published on a channel it listens on.
    Message(Arc<Event>),
    /// It fell too far behind, and hears no more.
    Cut,
}

/// What a server does with the messages its apps publish, besides handing
/// them to its own connections: as a node, it hands them to the other
/// nodes that serve apps.
pub trait Relay: Send + Sync + fmt::Debug {
    /// Hands on `message`, published on `channel` here, each as
    /// [`Channels::hear`] takes them.
    fn relay(&self, channel: &[u8], message: &[u8]);
}

/// A server that hands what its apps publish to its own connections
/// alone.
#[derive(Debug)]
struct Alone;

impl Relay for Alone {
    fn relay(&self, _channel: &[u8], _message: &[u8]) {}
}

/// The channels of a server's apps, and who listens on each, which a
/// `WebSocket` whose handler speaks GRIP listens and publishes on.
#[derive(Debug)]
pub struct Channels {
    listening: Mutex<HashMap<Channel, HashMap<u64, Inbox>>>,
    opened: AtomicU64,
    relay: Arc<dyn Relay>,
}

impl Default for Channels {
    fn default() -> Self {
        Self::relaying(Arc::new(Alone))
    }
}

impl Channels {
    /// Channels that hand what is published on them on through `relay`
    /// too.
    #[must_use]
    pub fn relaying(relay: Arc<dyn Relay>) -> Self {
        Self {
            listening: Mutex::default(),
            opened: AtomicU64::new(0),
            relay,
        }
    }

    /// Hands `message`, published on `channel` elsewhere and handed on
    /// here by a [`Relay`], to each connection that listens on it here.
    /// One that does not read is dropped.
    pub fn hear(&self, channel: &[u8], message: &[u8]) {
        if let (Some(channel), Some(message)) =
            (Channel::decode(channel), Event::of_published(message))
        {
            self.hand(&channel, &Arc::new(message));
        }
    }

    /// Hands `published`, which `app` of `space` published as a call
    /// of it applied, to each connection that listens on its channel,
    /// here and through the relay.
    pub fn announce(&self, space: SpaceId, app: &AppName, published: &Published) {
        let channel = Channel::new(space, app.clone(), published.channel());
        self.publish(&channel, &Arc::new(Event::from(published.said())));
    }

    /// What `published`, by `app` of `space`, is to other nodes: the
    /// channel and the message, as [`Channels::hear`] takes them.
    #[must_use]
    pub fn told(
        space: SpaceId,
        app: &AppName,
        published: &Published,
    ) -> Option<(Vec<u8>, Vec<u8>)> {
        let channel = Channel::new(space, app.clone(), published.channel());
        let message = Event::from(published.said()).published()?;
        Some((channel.encode(), message))
    }

    /// The space of the app whose channel nodes name `channel` to
    /// each other, if it names one.
    #[must_use]
    pub fn space(channel: &[u8]) -> Option<SpaceId> {
        Channel::decode(channel).map(|channel| channel.space())
    }

    /// Hands `message` to each connection that listens on `channel`, here
    /// and through the relay.
    pub(super) fn publish(&self, channel: &Channel, message: &Arc<Event>) {
        if let Some(published) = message.published() {
            self.relay.relay(&channel.encode(), &published);
            self.hand(channel, message);
        }
    }

    /// Hands `message` to each connection here that listens on `channel`.
    fn hand(&self, channel: &Channel, message: &Arc<Event>) {
        let mut listening = self.listening.lock();
        let Some(inboxes) = listening.get_mut(channel) else {
            return;
        };
        inboxes.retain(|_, inbox| inbox.hand(message) == Handed::Waits);
        if inboxes.is_empty() {
            let _forgotten = listening.remove(channel);
        }
    }

    /// How many channels are listened on.
    #[cfg(test)]
    pub(crate) fn listened(&self) -> usize {
        self.listening.lock().len()
    }

    /// Ears for a new connection, which hear nothing until they listen.
    pub(super) fn ears(self: &Arc<Self>) -> Ears {
        let (sender, receiver) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        Ears {
            id: self.opened.fetch_add(1, Ordering::Relaxed),
            channels: Arc::clone(self),
            inbox: Inbox {
                sender,
                waiting: Arc::clone(&waiting),
            },
            receiver,
            waiting,
            listened: Vec::new(),
        }
    }
}

/// Where a connection hears what is published, as the channels hand it
/// on.
#[derive(Debug, Clone)]
struct Inbox {
    sender: mpsc::UnboundedSender<Heard>,
    waiting: Arc<AtomicUsize>,
}

/// Whether a message went into an inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// It did, and waits to be heard.
    Waits,
    /// The inbox is cut off, or its connection gone: the channel forgets
    /// it.
    Gone,
}

impl Inbox {
    /// Hands `message` on, or cuts the inbox off when its connection is
    /// too far behind.
    fn hand(&self, message: &Arc<Event>) -> Handed {
        let size = message.size();
        let before = self.waiting.fetch_add(size, Ordering::Relaxed);
        if before.saturating_add(size) > MOST_WAITING {
            let _told = self.sender.send(Heard::Cut);
            return Handed::Gone;
        }
        match self.sender.send(Heard::Message(Arc::clone(message))) {
            Ok(()) => Handed::Waits,
            Err(_) => Handed::Gone,
        }
    }
}

/// What one connection listens on, and hears: it listens on nothing
/// more once dropped.
#[derive(Debug)]
pub(super) struct Ears {
    id: u64,
    channels: Arc<Channels>,
    inbox: Inbox,
    receiver: mpsc::UnboundedReceiver<Heard>,
    waiting: Arc<AtomicUsize>,
    listened: Vec<Channel>,
}

impl Ears {
    /// Listens on `channel` too.
    pub(super) fn listen(&mut self, channel: Channel) {
        if self.listened.contains(&channel) {
            return;
        }
        let _new = self
            .channels
            .listening
            .lock()
            .entry(channel.clone())
            .or_default()
            .insert(self.id, self.inbox.clone());
        self.listened.push(channel);
    }

    /// Listens on `channel` no more.
    pub(super) fn leave(&mut self, channel: &Channel) {
        self.listened.retain(|listened| listened != channel);
        forget(&mut self.channels.listening.lock(), channel, self.id);
    }

    /// Hands `message` to those who listen on `channel`, these ears too
    /// if they do.
    pub(super) fn publish(&self, channel: &Channel, message: &Arc<Event>) {
        self.channels.publish(channel, message);
    }

    /// The next thing the connection hears, once something is published
    /// on a channel it listens on.
    pub(super) async fn hear(&mut self) -> Heard {
        // The ears hold a sender of their own, so the channel never ends.
        let heard = self.receiver.recv().await.unwrap_or(Heard::Cut);
        if let Heard::Message(message) = &heard {
            let _heard = self.waiting.fetch_sub(message.size(), Ordering::Relaxed);
        }
        heard
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        let mut listening = self.channels.listening.lock();
        for channel in &self.listened {
            forget(&mut listening, channel, self.id);
        }
    }
}

/// Forgets the connection `id` listens on `channel`, and the channel once
/// none listens.
fn forget(listening: &mut HashMap<Channel, HashMap<u64, Inbox>>, channel: &Channel, id: u64) {
    if let Some(inboxes) = listening.get_mut(channel) {
        let _gone = inboxes.remove(&id);
        if inboxes.is_empty() {
            let _forgotten = listening.remove(channel);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_shard::SpaceId;
    use oleaph_storage::{Published, Said};

    use super::{Channel, Channels, Ears, Heard, MOST_WAITING};
    use crate::asked::Visit;
    use crate::socket::events::Event;

    /// What `ears` hear next, which must come within ten seconds.
    async fn heard(ears: &mut Ears) -> Heard {
        tokio::time::timeout(std::time::Duration::from_secs(10), ears.hear())
            .await
            .expect("nothing heard in time")
    }

    fn room(name: &str) -> Channel {
        in_room(SpaceId::new(1), name)
    }

    fn in_room(space: SpaceId, name: &str) -> Channel {
        let visit = Visit::of(&"/games/chat/room".parse().unwrap()).unwrap();
        visit.channel(space, name)
    }

    #[tokio::test]
    async fn ears_hear_the_channels_they_listen_on_until_they_leave() {
        let channels = Arc::new(Channels::default());
        let mut ears = channels.ears();
        let said = Arc::new(Event::Text(b"hi".to_vec()));
        ears.listen(room("a"));
        ears.listen(room("a"));
        channels.publish(&room("b"), &said);
        channels.publish(&room("a"), &said);
        assert_eq!(heard(&mut ears).await, Heard::Message(Arc::clone(&said)));
        let other = in_room(SpaceId::new(2), "a");
        assert_ne!(other, room("a"), "another space's app");
        ears.leave(&room("a"));
        assert!(channels.listening.lock().is_empty(), "forgotten");
        ears.listen(room("c"));
        ears.listen(room("d"));
        ears.leave(&room("c"));
        drop(ears);
        assert!(
            channels.listening.lock().is_empty(),
            "forgotten once dropped"
        );
    }

    #[test]
    fn channels_and_messages_read_back_as_relayed() {
        let channel = room("a");
        assert_eq!(Channel::decode(&channel.encode()), Some(channel.clone()));
        let encoded = channel.encode();
        for cut in 0..encoded.len().saturating_sub(1) {
            assert_ne!(Channel::decode(&encoded[..cut]), Some(channel.clone()));
        }
        for message in [Event::Text(b"hi".to_vec()), Event::Binary(vec![0, 1])] {
            let published = message.published().unwrap();
            assert_eq!(Event::of_published(&published), Some(message));
        }
        assert_eq!(Event::Open.published(), None, "only messages");
        assert_eq!(Event::of_published(&[2, 0]), None);
        assert_eq!(Event::of_published(&[]), None);
        assert_eq!(Channels::space(&encoded), Some(SpaceId::new(1)));
        assert_eq!(Channels::space(b"no channel"), None);
        let published = Published::new("a", Said::Text("hi".into()));
        let told = Channels::told(SpaceId::new(1), &"chat".parse().unwrap(), &published);
        assert_eq!(told, Some((encoded.clone(), b"\0hi".to_vec())));
        let channels = Channels::default();
        channels.hear(b"no channel", &[0]);
        channels.hear(&encoded, &[9]);
        assert!(channels.listening.lock().is_empty());
    }

    #[tokio::test]
    async fn what_an_app_announces_is_heard_on_its_channel_as_said() {
        let channels = Arc::new(Channels::default());
        let mut ears = channels.ears();
        ears.listen(room("a"));
        let app = "chat".parse().unwrap();
        let announce = |space: u32, name: &str, said: Said| {
            let space = SpaceId::new(space);
            channels.announce(space, &app, &Published::new(name, said));
        };
        announce(1, "b", Said::Text("elsewhere".into()));
        announce(2, "a", Said::Text("another space".into()));
        announce(1, "a", Said::Text("hi".into()));
        announce(1, "a", Said::Bytes([0, 1].into()));
        for said in [Event::Text(b"hi".to_vec()), Event::Binary(vec![0, 1])] {
            assert_eq!(heard(&mut ears).await, Heard::Message(Arc::new(said)));
        }
    }

    #[tokio::test]
    async fn ears_that_fall_too_far_behind_are_cut_off() {
        let channels = Arc::new(Channels::default());
        let mut ears = channels.ears();
        ears.listen(room("a"));
        let mebibyte = Arc::new(Event::Binary(vec![0; 1 << 20]));
        for _ in 0..(MOST_WAITING >> 20) {
            channels.publish(&room("a"), &mebibyte);
        }
        assert_eq!(
            heard(&mut ears).await,
            Heard::Message(Arc::clone(&mebibyte))
        );
        channels.publish(&room("a"), &mebibyte);
        assert!(
            !channels.listening.lock().is_empty(),
            "one heard makes room for one more"
        );
        channels.publish(&room("a"), &mebibyte);
        assert!(channels.listening.lock().is_empty(), "cut off");
        for _ in 0..(MOST_WAITING >> 20) {
            assert_eq!(
                heard(&mut ears).await,
                Heard::Message(Arc::clone(&mebibyte))
            );
        }
        assert_eq!(heard(&mut ears).await, Heard::Cut);
    }
}
