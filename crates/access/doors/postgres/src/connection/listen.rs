//! Who listens on which channel, and what `NOTIFY` tells them.
//!
//! A notice is told once the transaction that it is of is done, to those
//! who listen then, and is kept nowhere: whoever is not there does not hear
//! it later. Each hears what one server hands on in the order in which the
//! transactions came to their end there.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_doors::listening::{Alone, Ears, Heard, Inbox, Listeners, Message, Relay};
use oleaph_query::Notice;
use oleaph_shard::SpaceId;
use parking_lot::Mutex;

use crate::refusal::{Refusal, State};

/// The channels of a server's spaces, and who listens on each.
#[derive(Debug)]
pub struct Channels {
    listening: Mutex<Listeners<(SpaceId, String), Arc<Said>>>,
    opened: AtomicU64,
    relay: Arc<dyn Relay>,
}

impl Default for Channels {
    fn default() -> Self {
        Self::relaying(Arc::new(Alone))
    }
}

impl Channels {
    /// Channels that hand what clients say on them on through `relay` too.
    #[must_use]
    pub fn relaying(relay: Arc<dyn Relay>) -> Self {
        Self {
            listening: Mutex::default(),
            opened: AtomicU64::new(0),
            relay,
        }
    }

    /// Hands `message`, said on `channel` elsewhere and handed on here by a
    /// [`Relay`], to each connection that listens there.
    pub fn hear(&self, channel: &[u8], message: &[u8]) {
        if let Some((space, said)) = read(channel, message) {
            self.hand(space, &Arc::new(said));
        }
    }

    /// Hands `said` to each connection that listens on its channel in
    /// `space`, here and through the relay.
    fn publish(&self, space: SpaceId, said: Said) {
        let channel = [&space.get().to_le_bytes(), said.notice.channel().as_bytes()].concat();
        let payload = said.notice.payload().as_bytes();
        let message = [&said.process.to_le_bytes(), payload].concat();
        self.relay.relay(&channel, &message);
        self.hand(space, &Arc::new(said));
    }

    /// Hands `said` to each connection here that listens for it.
    fn hand(&self, space: SpaceId, said: &Arc<Said>) {
        let place = (space, said.notice.channel().to_owned());
        let _reached = self.listening.lock().hand(&place, said);
    }
}

/// What a relay handed on as `message` on `channel`, and in which space.
fn read(channel: &[u8], message: &[u8]) -> Option<(SpaceId, Said)> {
    let (space, name) = channel.split_first_chunk()?;
    let (process, payload) = message.split_first_chunk()?;
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).ok();
    let said = Said {
        process: u32::from_le_bytes(*process),
        notice: Notice::new(text(name)?, text(payload)?).ok()?,
    };
    Some((SpaceId::new(u32::from_le_bytes(*space)), said))
}

/// A notice, and who gave it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Said {
    /// The process, as clients call a connection.
    pub process: u32,
    pub notice: Notice,
}

/// What a connection heard, one after another: nothing, if it fell behind.
#[derive(Debug)]
pub(crate) struct Gathered(Vec<Arc<Said>>);

impl Gathered {
    /// What was said, in the order in which it is to be told.
    pub(crate) fn each(&self) -> impl Iterator<Item = &Said> {
        self.0.iter().map(Arc::as_ref)
    }
}

impl Message for Said {
    fn size(&self) -> usize {
        let (channel, payload) = (self.notice.channel(), self.notice.payload());
        channel.len().saturating_add(payload.len())
    }
}

/// What a transaction has done about channels once it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Word {
    /// Others are told.
    Tell(Notice),
    /// The connection listens on a channel.
    Listen(String),
    /// It does no more: on one, or on any.
    Leave(Option<String>),
}

/// What one connection listens on, and hears: nothing more once dropped.
#[derive(Debug)]
pub(super) struct Listens {
    channels: Arc<Channels>,
    space: SpaceId,
    id: u64,
    process: u32,
    inbox: Inbox<Arc<Said>>,
    ears: Ears<Arc<Said>>,
    keeping: Keeping,
}

/// Whether a connection keeps up with what it hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeping {
    Up,
    /// It fell too far behind, and hears no more.
    Behind,
}

impl Listens {
    /// Those of the connection `process` to `space`, which listens on none of
    /// the `channels` yet.
    pub(super) fn new(channels: Arc<Channels>, space: SpaceId, process: u32) -> Self {
        let (inbox, ears) = Ears::new();
        Self {
            id: channels.opened.fetch_add(1, Ordering::Relaxed),
            channels,
            space,
            process,
            inbox,
            ears,
            keeping: Keeping::Up,
        }
    }

    /// Does as `words` say, of one transaction that is done: it listens
    /// first, as it hears what it says itself, and says the same only once.
    pub(super) fn heed(&self, words: Vec<Word>) {
        let mut notices = Vec::new();
        for word in words {
            match word {
                Word::Tell(notice) => notices.push(notice),
                Word::Listen(name) => {
                    let mut listening = self.channels.listening.lock();
                    listening.listen((self.space, name), self.id, &self.inbox);
                }
                Word::Leave(Some(name)) => {
                    let mut listening = self.channels.listening.lock();
                    listening.leave(&(self.space, name), self.id);
                }
                Word::Leave(None) => self.channels.listening.lock().forget(self.id),
            }
        }
        let mut told = BTreeSet::new();
        notices.retain(|notice| told.insert(notice.clone()));
        for notice in notices {
            let process = self.process;
            self.channels.publish(self.space, Said { process, notice });
        }
    }

    /// Whether it keeps up with what it hears.
    ///
    /// # Errors
    ///
    /// It does not, and is to end.
    pub(super) fn check(&self) -> Result<(), Refusal> {
        match self.keeping {
            Keeping::Up => Ok(()),
            Keeping::Behind => {
                let said =
                    "terminating connection because it fell too far behind what it listens to";
                Err(Refusal::new(State::TooLarge, said).fatal())
            }
        }
    }

    /// What it heard, once there is something: whoever stops waiting loses
    /// nothing.
    pub(super) async fn next(&mut self) -> Gathered {
        let first = self.ears.next().await;
        let first = self.kept(first);
        Gathered(first.into_iter().chain(self.ready().0).collect())
    }

    /// What it heard by now.
    pub(super) fn ready(&mut self) -> Gathered {
        let each = std::iter::from_fn(|| {
            let heard = self.ears.ready()?;
            self.kept(heard)
        });
        Gathered(each.collect())
    }

    /// What was `heard`, unless it is that it fell behind.
    fn kept(&mut self, heard: Heard<Arc<Said>>) -> Option<Arc<Said>> {
        match heard {
            Heard::Message(said) => Some(said),
            Heard::Cut => {
                self.keeping = Keeping::Behind;
                None
            }
        }
    }
}

impl Drop for Listens {
    fn drop(&mut self) {
        self.channels.listening.lock().forget(self.id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use oleaph_doors::listening::{MOST_WAITING, Relay};
    use oleaph_query::Notice;
    use oleaph_shard::SpaceId;

    use super::{Channels, Gathered, Listens, Said, Word};

    /// The channels of another server, which hear all that is said on these.
    #[derive(Debug)]
    struct Toward(Arc<Channels>);

    impl Relay for Toward {
        fn relay(&self, channel: &[u8], message: &[u8]) {
            self.0.hear(channel, message);
        }
    }

    fn tell(channel: &str, payload: &str) -> Word {
        Word::Tell(Notice::new(channel.to_owned(), payload.to_owned()).unwrap())
    }

    fn listen(channel: &str) -> Word {
        Word::Listen(channel.to_owned())
    }

    fn texts(heard: &Gathered) -> Vec<String> {
        let text = |said: &Said| {
            let Said { process, notice } = said;
            format!("{process} {} {}", notice.channel(), notice.payload())
        };
        heard.each().map(text).collect()
    }

    #[test]
    fn whoever_listens_hears_what_is_said_on_the_same_channel_of_the_space() {
        let there = Arc::new(Channels::default());
        let here = Arc::new(Channels::relaying(Arc::new(Toward(Arc::clone(&there)))));
        let space = SpaceId::new(300);
        let mut one = Listens::new(Arc::clone(&here), space, 7);
        let mut far = Listens::new(there, space, 8);
        let mut other = Listens::new(Arc::clone(&here), SpaceId::new(301), 9);
        far.heed(vec![listen("a")]);
        other.heed(vec![listen("a")]);
        assert!(one.next().now_or_never().is_none());
        // It hears what it says itself, though it listens later, and once.
        one.heed(vec![
            tell("a", "x"),
            tell("a", ""),
            tell("a", "x"),
            listen("a"),
        ]);
        one.heed(vec![tell("b", "nobody"), tell("a", "x")]);
        for listens in [&mut one, &mut far] {
            let heard = listens.next().now_or_never().unwrap();
            assert_eq!(texts(&heard), ["7 a x", "7 a ", "7 a x"]);
        }
        assert!(texts(&other.ready()).is_empty());
        one.heed(vec![listen("b"), Word::Leave(Some("a".to_owned()))]);
        one.heed(vec![tell("a", "1"), tell("b", "2")]);
        assert_eq!(texts(&one.ready()), ["7 b 2"]);
        one.heed(vec![Word::Leave(None), tell("b", "3")]);
        assert!(texts(&one.ready()).is_empty());
        drop((one, other));
        assert_eq!(here.listening.lock().places().count(), 0);
    }

    #[test]
    fn what_is_no_notice_is_not_heard() {
        let channels = Arc::new(Channels::default());
        let mut one = Listens::new(Arc::clone(&channels), SpaceId::new(1), 7);
        one.heed(vec![listen("a")]);
        let channel = b"\x01\0\0\0a";
        for (named, message) in [
            (&channel[..], &b"\0\0\0"[..]),
            (&channel[..3], b"\0\0\0\0x"),
            (&channel[..4], b"\0\0\0\0x"),
            (channel, b"\0\0\0\0\xff"),
        ] {
            channels.hear(named, message);
        }
        assert!(texts(&one.ready()).is_empty());
        channels.hear(channel, b"\x02\x01\0\0x");
        assert_eq!(texts(&one.ready()), ["258 a x"]);
    }

    #[test]
    fn whoever_does_not_read_is_to_end() {
        let channels = Arc::new(Channels::default());
        let mut one = Listens::new(channels, SpaceId::new(1), 7);
        one.heed(vec![listen("a")]);
        let payload = "x".repeat(4000);
        let many = MOST_WAITING.div_ceil(payload.len());
        for number in 0..many {
            one.heed(vec![tell("a", &format!("{number}{payload}"))]);
        }
        one.check().unwrap();
        assert!(one.ready().each().count() < many);
        let _behind = one.check().unwrap_err();
    }
}
