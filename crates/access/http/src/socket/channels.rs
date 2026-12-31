//! Who listens on which channel of an app, for a server: a message
//! published on a channel goes to each `WebSocket` that listens on it,
//! and is kept nowhere. A message reaches those who listen when it is
//! published, at most once: one that comes while none listens is gone.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_doors::listening::{self, Alone, Heard, Inbox, Listeners, Relay};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Published};
use parking_lot::Mutex;

use super::events::Event;
use crate::asked::Channel;

/// The channels of a server's apps, and who listens on each, which a
/// `WebSocket` whose handler speaks GRIP listens and publishes on.
#[derive(Debug)]
pub struct Channels {
    listening: Mutex<Listeners<Channel, Arc<Event>>>,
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

    /// The same, on the channel of that name of the same app of `space`,
    /// whatever space `channel` names: other nodes know a space that shares a
    /// shard by another id than this one does.
    pub fn hear_of(&self, space: SpaceId, channel: &[u8], message: &[u8]) {
        if let (Some(channel), Some(message)) =
            (Channel::decode(channel), Event::of_published(message))
        {
            self.hand(&channel.of(space), &Arc::new(message));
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
    /// and through the relay, unless no one else knows the space by its id.
    pub(super) fn publish(&self, channel: &Channel, message: &Arc<Event>) {
        if let Some(published) = message.published() {
            if !channel.space().is_private() {
                self.relay.relay(&channel.encode(), &published);
            }
            self.hand(channel, message);
        }
    }

    /// Hands `message` to each connection here that listens on `channel`.
    fn hand(&self, channel: &Channel, message: &Arc<Event>) {
        let _reached = self.listening.lock().hand(channel, message);
    }

    /// How many channels are listened on.
    #[cfg(test)]
    pub(crate) fn listened(&self) -> usize {
        self.listening.lock().places().count()
    }

    /// Ears for a new connection, which hear nothing until they listen.
    pub(super) fn ears(self: &Arc<Self>) -> Ears {
        let (inbox, heard) = listening::Ears::new();
        Ears {
            id: self.opened.fetch_add(1, Ordering::Relaxed),
            channels: Arc::clone(self),
            inbox,
            heard,
            listened: Vec::new(),
        }
    }
}

/// What one connection listens on, and hears: it listens on nothing
/// more once dropped.
#[derive(Debug)]
pub(super) struct Ears {
    id: u64,
    channels: Arc<Channels>,
    inbox: Inbox<Arc<Event>>,
    heard: listening::Ears<Arc<Event>>,
    listened: Vec<Channel>,
}

impl Ears {
    /// Listens on `channel` too.
    pub(super) fn listen(&mut self, channel: Channel) {
        if self.listened.contains(&channel) {
            return;
        }
        let mut listening = self.channels.listening.lock();
        listening.listen(channel.clone(), self.id, &self.inbox);
        drop(listening);
        self.listened.push(channel);
    }

    /// Listens on `channel` no more.
    pub(super) fn leave(&mut self, channel: &Channel) {
        self.listened.retain(|listened| listened != channel);
        self.channels.listening.lock().leave(channel, self.id);
    }

    /// Hands `message` to those who listen on `channel`, these ears too
    /// if they do.
    pub(super) fn publish(&self, channel: &Channel, message: &Arc<Event>) {
        self.channels.publish(channel, message);
    }

    /// The next thing the connection hears, once something is published
    /// on a channel it listens on.
    pub(super) async fn hear(&mut self) -> Heard<Arc<Event>> {
        // The ears hold an inbox of their own, so there is always more to come.
        self.heard.next().await
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        let mut listening = self.channels.listening.lock();
        for channel in &self.listened {
            listening.leave(channel, self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_doors::listening::{MOST_WAITING, Relay};
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Published, Said};

    use super::{Channel, Channels, Ears, Heard};
    use crate::asked::Visit;
    use crate::socket::events::Event;

    /// What `ears` hear next, which must come within ten seconds.
    async fn heard(ears: &mut Ears) -> Heard<Arc<Event>> {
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
        assert!(
            channels.listening.lock().places().next().is_none(),
            "forgotten"
        );
        ears.listen(room("c"));
        ears.listen(room("d"));
        ears.leave(&room("c"));
        drop(ears);
        assert!(
            channels.listening.lock().places().next().is_none(),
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
        assert!(channels.listening.lock().places().next().is_none());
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

    /// Keeps what it is to relay.
    #[derive(Debug, Default)]
    struct Relayed(parking_lot::Mutex<Vec<Vec<u8>>>);

    impl Relay for Relayed {
        fn relay(&self, channel: &[u8], _message: &[u8]) {
            self.0.lock().push(channel.to_vec());
        }
    }

    /// Another node may know another space by the same id.
    #[tokio::test]
    async fn no_other_node_is_told_a_space_s_private_id() {
        let relayed = Arc::new(Relayed::default());
        let relay: Arc<dyn Relay> = Arc::<Relayed>::clone(&relayed);
        let channels = Arc::new(Channels::relaying(relay));
        let private = in_room(SpaceId::private(0).unwrap(), "a");
        let mut ears = channels.ears();
        ears.listen(private.clone());
        let said = Arc::new(Event::Text(b"hi".to_vec()));
        channels.publish(&private, &said);
        channels.publish(&room("a"), &said);
        assert_eq!(heard(&mut ears).await, Heard::Message(Arc::clone(&said)));
        assert_eq!(*relayed.0.lock(), [room("a").encode()]);
    }

    #[tokio::test]
    async fn a_channel_is_heard_as_another_space_s() {
        let channels = Arc::new(Channels::default());
        let mut ears = channels.ears();
        ears.listen(room("a"));
        let theirs = in_room(SpaceId::new(9), "a").encode();
        channels.hear(&theirs, b"\0theirs");
        channels.hear_of(SpaceId::new(1), &theirs, b"\0ours");
        let ours = Event::Text(b"ours".to_vec());
        assert_eq!(heard(&mut ears).await, Heard::Message(Arc::new(ours)));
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
            channels.listening.lock().places().next().is_some(),
            "one heard makes room for one more"
        );
        channels.publish(&room("a"), &mebibyte);
        assert!(
            channels.listening.lock().places().next().is_none(),
            "cut off"
        );
        for _ in 0..(MOST_WAITING >> 20) {
            assert_eq!(
                heard(&mut ears).await,
                Heard::Message(Arc::clone(&mebibyte))
            );
        }
        assert_eq!(heard(&mut ears).await, Heard::Cut);
    }
}
