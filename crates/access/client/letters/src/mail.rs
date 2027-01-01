//! How a client reaches the members of committees by letters.

use std::collections::BTreeMap;
use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::mem;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use futures_channel::oneshot;
use futures_util::future::{Either, join_all, select};
use futures_util::{Stream, StreamExt as _};
use oleaph_client::{Introduction, Mismatch, Reach, Reply, Request, Signer, Time};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{KeyPurpose, NodeSecret, Principal, SigningKey, VerifyingKey};
use parking_lot::Mutex;

use crate::bag::{Carried, LETTERS, packed};
use crate::letter::{Cover, Name, Refused, Stamp, answered};

/// The most bytes of requests in one bag, unless one is longer: a node takes
/// twice as many.
const FULL: usize = 16 << 20;

/// How long the answers still come in that nobody waits for any more, so that
/// the connection is there for the next bag: to give one up closes it.
const LINGER: Duration = Duration::from_secs(1);

/// What comes back for a bag, as it comes: each a [`Carried`].
pub type Coming = Pin<Box<dyn Stream<Item = io::Result<Vec<u8>>> + Send>>;

/// What takes bags to a node that passes the letters on.
pub trait Carrier: fmt::Debug + Send + Sync {
    /// Takes `bag` there. To drop what comes back gives it up.
    ///
    /// It fails with a [`Mismatch`] if the node and the client cannot talk.
    fn carry(&self, bag: Vec<u8>) -> Coming;
}

/// Reaches nodes by letters that a node in between passes on.
#[derive(Debug, Clone)]
pub struct Mail<T> {
    office: Arc<Office<T>>,
}

#[derive(Debug)]
struct Office<T> {
    key: SigningKey,
    /// The client's word on whom it speaks for.
    word: Vec<u8>,
    /// Whether a member wanted to be told.
    introduces: AtomicBool,
    carrier: Arc<dyn Carrier>,
    time: T,
    /// What goes out next.
    outbox: Mutex<Vec<Outgoing>>,
}

/// A letter that is not written yet.
#[derive(Debug)]
struct Outgoing {
    key: VerifyingKey,
    request: Vec<u8>,
    waits: Waiter,
}

/// Who waits for an answer.
type Waiter = oneshot::Sender<Result<Reply, Unanswered>>;

/// Why there is no reply.
#[derive(Debug, Clone, thiserror::Error)]
enum Unanswered {
    /// The member, or the node in between, says that it will not.
    #[error("{0}")]
    Mismatched(Mismatch),
    /// The member is to be told whom the client speaks for.
    #[error("the member is to be told whom the client speaks for")]
    Unintroduced,
    #[error("{0}")]
    Lost(Arc<str>),
}

impl Unanswered {
    fn lost(why: &(impl ToString + ?Sized)) -> Self {
        Self::Lost(why.to_string().into())
    }
}

impl From<io::Error> for Unanswered {
    fn from(error: io::Error) -> Self {
        Mismatch::of(&error).map_or_else(|| Self::lost(&error), Self::Mismatched)
    }
}

impl From<Unanswered> for io::Error {
    fn from(why: Unanswered) -> Self {
        // That it was not delivered is the word of whoever lies between, so it
        // is never of the kind that says so.
        match why {
            Unanswered::Mismatched(mismatch) => {
                Self::new(io::ErrorKind::ConnectionRefused, mismatch)
            }
            other @ (Unanswered::Unintroduced | Unanswered::Lost(_)) => Self::other(other),
        }
    }
}

impl<T: Time + Clone + Send + 'static> Mail<T> {
    /// Letters that the client which holds `secret` writes, speaking for whom
    /// `signer` does, and `carrier` takes to a node.
    ///
    /// # Errors
    ///
    /// When whom it speaks for does not encode.
    pub fn new(
        secret: &NodeSecret,
        signer: &Signer,
        (carrier, time): (Arc<dyn Carrier>, T),
    ) -> io::Result<Self> {
        let key = secret.signing_key(KeyPurpose::Transport);
        let mut word = Vec::new();
        Introduction::new(signer, &key.verifying_key()).encode(&mut word)?;
        Ok(Self {
            office: Arc::new(Office {
                key,
                word,
                introduces: AtomicBool::new(false),
                carrier,
                time,
                outbox: Mutex::default(),
            }),
        })
    }

    /// What the holder of `key` answers to `request`.
    async fn ask(&self, key: &VerifyingKey, request: Vec<u8>) -> Result<Reply, Unanswered> {
        let (waits, answer) = oneshot::channel();
        let outgoing = Outgoing {
            key: key.clone(),
            request,
            waits,
        };
        let is_first = {
            let mut outbox = self.office.outbox.lock();
            outbox.push(outgoing);
            outbox.len() == 1
        };
        if is_first {
            // Apart from who asks, as others' letters go with it.
            let office = Arc::clone(&self.office);
            if let Err(task) = T::apart(Box::pin(async move { office.send().await })) {
                task.await;
            }
        }
        let answer = answer.await;
        answer.unwrap_or_else(|_| Err(Unanswered::lost("the letter was not sent")))
    }
}

impl<T: Time + Clone + Send + 'static> Reach for Mail<T> {
    async fn reach(&self, _node: NodeId, peer: &Peer, request: &Request) -> io::Result<Reply> {
        let request = request.encode()?;
        let introduced = self.office.introduces.load(Ordering::Relaxed);
        match self.ask(peer.key().key(), request.clone()).await {
            Err(Unanswered::Unintroduced) if !introduced => {
                self.office.introduces.store(true, Ordering::Relaxed);
                Ok(self.ask(peer.key().key(), request).await?)
            }
            answer => Ok(answer?),
        }
    }
}

/// Returns once whatever else is ready to go on did.
async fn turn() {
    let mut is_over = false;
    poll_fn(|context| {
        if mem::replace(&mut is_over, true) {
            return Poll::Ready(());
        }
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// The letters `outgoing`, parted into what goes into one bag each.
fn parted(outgoing: Vec<Outgoing>) -> Vec<Vec<Outgoing>> {
    let mut bags: Vec<Vec<Outgoing>> = Vec::new();
    let mut held = 0_usize;
    for letter in outgoing {
        let length = letter.request.len();
        held = held.saturating_add(length);
        match bags.last_mut() {
            Some(bag) if bag.len() < LETTERS && held <= FULL => bag.push(letter),
            _ => {
                held = length;
                bags.push(vec![letter]);
            }
        }
    }
    bags
}

impl<T: Time> Office<T> {
    /// Sends what is asked at this moment.
    async fn send(&self) {
        turn().await;
        let outgoing = mem::take(&mut *self.outbox.lock());
        let bags = parted(outgoing).into_iter().map(|bag| self.deliver(bag));
        let _delivered = join_all(bags).await;
    }

    /// Sends the letters `outgoing` in one bag, and hands out the answers.
    async fn deliver(&self, outgoing: Vec<Outgoing>) {
        let mut waiting = match self.carry(outgoing) {
            Ok(waiting) => waiting,
            Err((error, letters)) => return lose(letters, &error.into()),
        };
        if let Some(why) = waiting.heard().await {
            return lose(waiting.letters, &why);
        }
        // It is still read to its end, if that comes soon.
        let rest = waiting.coming.for_each(|_| async {});
        let _ended = self.time.within(LINGER, rest).await;
    }

    /// Hands the carrier a bag of the letters `outgoing`.
    fn carry(&self, outgoing: Vec<Outgoing>) -> Result<Waiting, (io::Error, Letters)> {
        let mut requests: Vec<Vec<u8>> = Vec::new();
        let mut placed = Vec::new();
        let drawn = Stamp::draw(self.time.now());
        // One that is drawn anew for nothing, if none could be drawn.
        let mut letters = Letters::new();
        let mut names = Vec::new();
        for (place, letter) in (0..).zip(outgoing) {
            let to = Principal::of(&letter.key);
            let known = requests
                .iter()
                .position(|request| *request == letter.request);
            let name = drawn
                .as_ref()
                .map_or([0; 32], |stamp| stamp.names(&to, &letter.request));
            placed.push((to, known.unwrap_or(requests.len())));
            if known.is_none() {
                requests.push(letter.request);
            }
            names.push(name);
            let written = Written {
                key: letter.key,
                name,
                waits: letter.waits,
            };
            let _none = letters.insert(place, written);
        }
        let word = if self.introduces.load(Ordering::Relaxed) {
            self.word.clone()
        } else {
            Vec::new()
        };
        let bag = drawn.and_then(|stamp| {
            let cover = Cover::sign(&self.key, stamp, (names, word));
            packed(&cover, &requests, &placed)
        });
        match bag {
            Ok(bag) => Ok(Waiting {
                coming: self.carrier.carry(bag),
                letters,
            }),
            Err(error) => Err((error, letters)),
        }
    }
}

/// A letter that is under way.
struct Written {
    key: VerifyingKey,
    name: Name,
    waits: Waiter,
}

/// The letters of a bag that were not answered yet, by their places.
type Letters = BTreeMap<u32, Written>;

/// A bag that is under way.
struct Waiting {
    coming: Coming,
    letters: Letters,
}

impl Waiting {
    /// Hands out the answers as they come: why no more do, unless nobody waits
    /// for one any more.
    async fn heard(&mut self) -> Option<Unanswered> {
        loop {
            let next = {
                let nobody = pin!(unwanted(&mut self.letters));
                match select(self.coming.next(), nobody).await {
                    Either::Left((next, _)) => next,
                    Either::Right(_) => return None,
                }
            };
            match next {
                Some(Ok(carried)) => hand(&mut self.letters, &carried),
                Some(Err(error)) => return Some(error.into()),
                None => return Some(Unanswered::lost("the node did not say what became of it")),
            }
        }
    }
}

/// Returns once nobody waits for any of `letters`.
fn unwanted(letters: &mut Letters) -> impl Future<Output = ()> {
    poll_fn(|context| {
        letters.retain(|_, letter| letter.waits.poll_canceled(context).is_pending());
        if letters.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
}

/// Hands out what `carried` says became of one of `letters`.
fn hand(letters: &mut Letters, carried: &[u8]) {
    let Ok((place, carried)) = Carried::decode(carried) else {
        return;
    };
    let Some(letter) = letters.remove(&place) else {
        return;
    };
    let answer = match carried {
        Carried::Answered(answer) => match answered(&letter.key, &letter.name, &answer) {
            Some(Ok(reply)) => Ok(reply),
            Some(Err(refused)) => Err(refusal(refused)),
            None => Err(Unanswered::lost("the member did not sign what came")),
        },
        Carried::Unknown => Err(Unanswered::lost("the node does not know the member")),
        Carried::Lost => Err(Unanswered::lost("the member did not answer the node")),
    };
    let _gone = letter.waits.send(answer);
}

fn refusal(refused: Refused) -> Unanswered {
    match refused {
        Refused::Release => Unanswered::Mismatched(Mismatch::Release),
        Refused::Stranger => Unanswered::Mismatched(Mismatch::Stranger),
        Refused::Unintroduced => Unanswered::Unintroduced,
        Refused::Late => Unanswered::lost(&refused),
    }
}

/// Tells those who wait for `letters` that nothing comes, and `why`.
fn lose(letters: Letters, why: &Unanswered) {
    for letter in letters.into_values() {
        let _gone = letter.waits.send(Err(why.clone()));
    }
}

#[cfg(test)]
mod tests;
