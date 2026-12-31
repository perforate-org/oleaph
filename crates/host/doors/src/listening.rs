//! Who listens where, for a server that hands them what is published.
//!
//! Each connection has [`Ears`] of its own, and the server an [`Inbox`] that
//! they hear. Nothing is kept: what comes while nobody listens is gone, and
//! whoever reads too slowly is cut off, so that they hold up nobody.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;

/// The most bytes of messages a connection may have waiting to be sent:
/// past them, it is cut off, so that no one who reads slowly holds up
/// those who publish. Redis's hard limit for listeners.
pub const MOST_WAITING: usize = 32 << 20;

/// What is published.
pub trait Message {
    /// How many bytes it holds, as the limit of a connection counts them.
    fn size(&self) -> usize;
}

impl<M: Message + ?Sized> Message for Arc<M> {
    fn size(&self) -> usize {
        M::size(self)
    }
}

/// Where a server hands on what is published on it, beyond its own
/// connections: to the other servers, which hand it to theirs.
pub trait Relay: Send + Sync + fmt::Debug {
    /// Hands on `message`, published on `channel` here, each as the other
    /// servers take them.
    fn relay(&self, channel: &[u8], message: &[u8]);
}

/// A server that hands what is published on it to its own connections alone.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_structs, reason = "there is nothing to say of it")]
pub struct Alone;

impl Relay for Alone {
    fn relay(&self, _channel: &[u8], _message: &[u8]) {}
}

/// What a connection hears.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is nothing else to hear")]
pub enum Heard<M> {
    /// Something that was published where it listens.
    Message(M),
    /// It fell too far behind, and hears no more.
    Cut,
}

/// Where a connection hears what is published, as a server hands it on.
#[derive(Debug)]
pub struct Inbox<M> {
    sender: mpsc::UnboundedSender<Heard<M>>,
    waiting: Arc<AtomicUsize>,
}

impl<M> Clone for Inbox<M> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            waiting: Arc::clone(&self.waiting),
        }
    }
}

/// Whether a message went into an inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// It did, and waits to be heard.
    Waits,
    /// The inbox is cut off, or its connection gone: it is to be forgotten.
    Gone,
}

impl<M: Message> Inbox<M> {
    /// Hands `message` on, or cuts the inbox off when its connection is too
    /// far behind.
    fn hand(&self, message: M) -> Handed {
        let size = message.size();
        let before = self.waiting.fetch_add(size, Ordering::Relaxed);
        if before.saturating_add(size) > MOST_WAITING {
            let _told = self.sender.send(Heard::Cut);
            return Handed::Gone;
        }
        match self.sender.send(Heard::Message(message)) {
            Ok(()) => Handed::Waits,
            Err(_) => Handed::Gone,
        }
    }
}

/// A connection's end of its inbox: what it heard, in the order it was
/// published.
#[derive(Debug)]
pub struct Ears<M> {
    receiver: mpsc::UnboundedReceiver<Heard<M>>,
    waiting: Arc<AtomicUsize>,
}

impl<M: Message> Ears<M> {
    /// An inbox and the ears that hear what goes into it.
    #[must_use]
    pub fn new() -> (Inbox<M>, Self) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let inbox = Inbox {
            sender,
            waiting: Arc::clone(&waiting),
        };
        (inbox, Self { receiver, waiting })
    }

    /// The next thing heard, once there is one: whoever stops waiting for it
    /// loses nothing. Nothing more comes once every inbox is gone.
    pub async fn next(&mut self) -> Heard<M> {
        let heard = self.receiver.recv().await.unwrap_or(Heard::Cut);
        self.taken(&heard);
        heard
    }

    /// The next thing heard, if one waits.
    pub fn ready(&mut self) -> Option<Heard<M>> {
        let heard = self.receiver.try_recv().ok()?;
        self.taken(&heard);
        Some(heard)
    }

    fn taken(&self, heard: &Heard<M>) {
        if let Heard::Message(message) = heard {
            let _before = self.waiting.fetch_sub(message.size(), Ordering::Relaxed);
        }
    }
}

/// Each connection that listens, by its id, in each place.
#[derive(Debug)]
pub struct Listeners<K, M> {
    places: HashMap<K, BTreeMap<u64, Inbox<M>>>,
}

impl<K, M> Default for Listeners<K, M> {
    fn default() -> Self {
        Self {
            places: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, M: Message> Listeners<K, M> {
    /// Has connection `id` hear on `inbox` what is published at `place`.
    pub fn listen(&mut self, place: K, id: u64, inbox: &Inbox<M>) {
        let inboxes = self.places.entry(place).or_default();
        let _before = inboxes.insert(id, inbox.clone());
    }

    /// Has connection `id` no longer hear what is published at `place`.
    pub fn leave<Q: Eq + Hash + ?Sized>(&mut self, place: &Q, id: u64)
    where
        K: Borrow<Q>,
    {
        let _left = self.keep(place, |inboxes| {
            let _gone = inboxes.remove(&id);
        });
    }

    /// Hands `message` to each connection that listens at `place`: how many
    /// it reached. Those that are cut off or gone are forgotten there.
    pub fn hand<Q: Eq + Hash + ?Sized>(&mut self, place: &Q, message: &M) -> usize
    where
        K: Borrow<Q>,
        M: Clone,
    {
        self.keep(place, |inboxes| {
            inboxes.retain(|_, inbox| inbox.hand(message.clone()) == Handed::Waits);
        })
    }

    /// Hands `message` to each connection that listens at `place`, where none
    /// does from then on: which did.
    pub fn close<Q: Eq + Hash + ?Sized>(&mut self, place: &Q, message: &M) -> Vec<u64>
    where
        K: Borrow<Q>,
        M: Clone,
    {
        let inboxes = self.places.remove(place).into_iter().flatten();
        let handed = inboxes.map(|(id, inbox)| {
            let _handed = inbox.hand(message.clone());
            id
        });
        handed.collect()
    }

    /// Forgets connection `id` everywhere.
    pub fn forget(&mut self, id: u64) {
        self.places.retain(|_, inboxes| {
            let _gone = inboxes.remove(&id);
            !inboxes.is_empty()
        });
    }

    /// The places where some connection listens.
    pub fn places(&self) -> impl Iterator<Item = &K> {
        self.places.keys()
    }

    /// How many connections listen at `place`.
    #[must_use]
    pub fn listening<Q: Eq + Hash + ?Sized>(&self, place: &Q) -> usize
    where
        K: Borrow<Q>,
    {
        self.places.get(place).map_or(0, BTreeMap::len)
    }

    /// Does `change` to those who listen at `place`, which is forgotten once
    /// nobody does: how many do.
    fn keep<Q: Eq + Hash + ?Sized>(
        &mut self,
        place: &Q,
        change: impl FnOnce(&mut BTreeMap<u64, Inbox<M>>),
    ) -> usize
    where
        K: Borrow<Q>,
    {
        let Some(inboxes) = self.places.get_mut(place) else {
            return 0;
        };
        change(inboxes);
        let left = inboxes.len();
        if inboxes.is_empty() {
            let _forgotten = self.places.remove(place);
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Ears, Heard, Listeners, MOST_WAITING, Message};

    impl Message for [u8] {
        fn size(&self) -> usize {
            self.len()
        }
    }

    type Bytes = Arc<[u8]>;

    #[tokio::test]
    async fn whoever_listens_hears_what_is_published_there_in_order() {
        let mut listeners: Listeners<&str, Bytes> = Listeners::default();
        let (first, mut hears) = Ears::new();
        let (second, mut other) = Ears::new();
        listeners.listen("a", 1, &first);
        listeners.listen("a", 1, &first);
        listeners.listen("a", 2, &second);
        listeners.listen("b", 2, &second);
        let said = |text: &str| Bytes::from(text.as_bytes());
        assert_eq!(listeners.hand("a", &said("hi")), 2);
        assert_eq!(listeners.hand("b", &said("ho")), 1);
        assert_eq!(listeners.hand("c", &said("nobody")), 0);
        assert_eq!(hears.next().await, Heard::Message(said("hi")));
        assert_eq!(hears.ready(), None, "once");
        assert_eq!(other.ready(), Some(Heard::Message(said("hi"))));
        assert_eq!(other.next().await, Heard::Message(said("ho")));
        listeners.leave("a", 1);
        assert_eq!([listeners.listening("a"), listeners.listening("c")], [1, 0]);
        assert_eq!(listeners.hand("a", &said("again")), 1);
        assert_eq!(hears.ready(), None, "it left");
        listeners.leave("a", 2);
        let places: Vec<_> = listeners.places().collect();
        assert_eq!(places, [&"b"]);
        listeners.forget(1);
        assert_eq!(listeners.listening("b"), 1);
        listeners.forget(2);
        assert_eq!(listeners.places().count(), 0);
    }

    #[tokio::test]
    async fn whoever_is_gone_is_forgotten() {
        let mut listeners: Listeners<&str, Bytes> = Listeners::default();
        let (inbox, ears) = Ears::new();
        listeners.listen("a", 1, &inbox);
        drop(ears);
        assert_eq!(listeners.hand("a", &Bytes::from(&b"hi"[..])), 0);
        assert_eq!(listeners.places().count(), 0);
    }

    #[tokio::test]
    async fn whoever_falls_too_far_behind_is_cut_off() {
        let mut listeners: Listeners<&str, Bytes> = Listeners::default();
        let (inbox, mut ears) = Ears::new();
        listeners.listen("a", 1, &inbox);
        let mebibyte = Bytes::from(vec![0; 1 << 20]);
        for _ in 0..(MOST_WAITING >> 20) {
            assert_eq!(listeners.hand("a", &mebibyte), 1);
        }
        assert_eq!(ears.next().await, Heard::Message(Arc::clone(&mebibyte)));
        assert_eq!(listeners.hand("a", &mebibyte), 1, "one heard makes room");
        assert_eq!(listeners.hand("a", &mebibyte), 0, "cut off");
        assert_eq!(listeners.places().count(), 0);
        for _ in 0..(MOST_WAITING >> 20) {
            assert_eq!(ears.next().await, Heard::Message(Arc::clone(&mebibyte)));
        }
        assert_eq!(ears.next().await, Heard::Cut);
    }
}
