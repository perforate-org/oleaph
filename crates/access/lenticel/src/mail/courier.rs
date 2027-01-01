//! Carrying mails between the shard whose apps sent them and a mailbox.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::join_all;
use oleaph_client::{Error, Shards};
use oleaph_storage::{Call, Deadline, MailId, Mailed, OutcallId, Outcalled, Posted, Sent};

use super::mailbox::{Letter, OleaphMailbox};

/// How many mails one write brings to the mailbox at most.
const MOST_LETTERS: usize = 256;

/// How many bytes of mails one write brings to the mailbox, but for its last.
const MOST_BYTES: usize = 1 << 20;

/// How many mails one round looks for an end of. The runner does them one at
/// a time in about the order they were brought in, so the ends come at the
/// front.
const MOST_ENDS: usize = 32;

/// The outcalls of the apps of one shard, as its leader has them.
pub trait Outbox: Send + Sync {
    /// The outcall `id`, if the leader holds it: it may lag its shard.
    fn awaited(&self, id: OutcallId) -> Option<Sent>;

    /// Which of `mails`, each with the first key of its handler, the shard
    /// holds the key of and awaits no answer to, as of a moment after this
    /// is called.
    ///
    /// # Errors
    ///
    /// When it cannot be told now, as when another node leads.
    fn settled(
        &self,
        mails: &[(MailId, Vec<u8>)],
    ) -> impl Future<Output = Result<Vec<MailId>, Error>> + Send;

    /// Waits until no power loss takes back what the leader holds now: the
    /// mails it awaits answers to, and that it awaits no more.
    ///
    /// # Errors
    ///
    /// When it cannot be told now, as when another node leads.
    fn firm(&self) -> impl Future<Output = Result<(), Error>> + Send;

    /// Hands `outcalled` to the handler that `sent` names.
    fn tell(&self, sent: Sent, outcalled: Outcalled) -> impl Future<Output = Told> + Send;
}

/// What came of telling an app how its mail ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Told {
    /// Its shard awaits the answer no more: the handler ran, or never will.
    Settled,
    /// It is to be told again, if its shard still awaits the answer.
    Later,
}

/// What a round of a [`Courier`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Round {
    /// Nothing is left to do until the shard's apps send another mail.
    Done,
    /// Nothing: it waits for the daemon.
    Waiting,
    /// A step, and the next one may follow at once.
    Moved,
}

/// Carries the mails of one shard's apps to one daemon, for its leader.
///
/// It brings each to the daemon's mailbox, tells the app how it ended, and
/// then has the mailbox forget it (`specs/mailbox`).
///
/// It may stop anywhere, and another go on, or carry the same meanwhile: the
/// mailbox takes each mail once, and the shard one answer.
#[derive(Debug)]
pub struct Courier<S, O> {
    mailbox: OleaphMailbox<S>,
    outbox: O,
    began: Began,
    /// The mails that are in the mailbox, or were.
    brought: BTreeMap<OutcallId, Brought>,
    /// The mails whose apps were told, for the mailbox to forget.
    told: BTreeSet<MailId>,
}

/// Whether a courier has seen what others left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Began {
    NotYet,
    Already,
}

/// A mail that is in the mailbox, or was.
#[derive(Debug)]
struct Brought {
    posted: Posted,
    home: Vec<u8>,
}

impl Brought {
    /// What `sent` is in the mailbox, if it is a mail that was posted.
    fn of(sent: &Sent) -> Option<Self> {
        Some(Self {
            posted: sent.outcall().mail()?.posted()?,
            home: Call::handling(sent).home(),
        })
    }
}

/// Mails that one write brings to the mailbox.
#[derive(Debug, Default)]
struct Batch {
    mails: Vec<(OutcallId, Brought)>,
    letters: Vec<Letter>,
    bytes: usize,
}

impl Batch {
    fn add(&mut self, mail: (OutcallId, Brought), letter: Letter) {
        self.bytes = self.bytes.saturating_add(letter.size());
        self.mails.push(mail);
        self.letters.push(letter);
    }

    /// Whether it is to be brought before another mail is added.
    const fn is_full(&self) -> bool {
        self.bytes >= MOST_BYTES || self.letters.len() == MOST_LETTERS
    }

    /// Brings it to `mailbox`, if it holds anything: its mails, which are
    /// there then.
    async fn go_to<S: Shards + Send + Sync>(
        self,
        mailbox: &OleaphMailbox<S>,
    ) -> Result<Vec<(OutcallId, Brought)>, Error> {
        if !self.letters.is_empty() {
            mailbox.bring(&self.letters).await?;
        }
        Ok(self.mails)
    }
}

impl<S: Shards + Send + Sync, O: Outbox> Courier<S, O> {
    /// Carries what `outbox` holds to `mailbox`.
    #[must_use]
    pub const fn new(mailbox: OleaphMailbox<S>, outbox: O) -> Self {
        Self {
            mailbox,
            outbox,
            began: Began::NotYet,
            brought: BTreeMap::new(),
            told: BTreeSet::new(),
        }
    }

    /// Does what there is to do `now` for the mails to the daemon among the
    /// outcalls `awaited`.
    ///
    /// # Errors
    ///
    /// When a shard did not answer: the next round goes on.
    pub async fn round(
        &mut self,
        awaited: &BTreeSet<OutcallId>,
        now: Deadline,
    ) -> Result<Round, Error> {
        if self.began == Began::NotYet {
            self.begin(awaited).await?;
            self.began = Began::Already;
        }
        let mut moved = self.drop_settled(awaited).await?;
        moved |= self.bring(awaited).await?;
        self.expire(now).await?;
        moved |= self.tell().await?;
        self.forget().await?;
        Ok(if moved {
            Round::Moved
        } else if self.brought.is_empty() {
            Round::Done
        } else {
            Round::Waiting
        })
    }

    /// Learns which of `awaited` an earlier leader brought, and which mails
    /// it had not forgotten though their apps were told.
    async fn begin(&mut self, awaited: &BTreeSet<OutcallId>) -> Result<(), Error> {
        let untold = self.mailbox.untold().await?;
        if !untold.is_empty() {
            self.told.extend(self.outbox.settled(&untold).await?);
        }
        let brought = |id: &OutcallId| Some((*id, Brought::of(&self.outbox.awaited(*id)?)?));
        let mails: Vec<_> = awaited.iter().filter_map(brought).collect();
        if mails.is_empty() {
            return Ok(());
        }
        let ids: Vec<_> = mails.iter().map(|(_, mail)| mail.posted.id()).collect();
        let missing = self.mailbox.missing(&ids).await?;
        let missing: BTreeSet<_> = missing.into_iter().collect();
        let here = mails
            .into_iter()
            .filter(|(_, mail)| !missing.contains(&mail.posted.id()));
        self.brought.extend(here);
        Ok(())
    }

    /// Drops the mails that are not `awaited` any more, though this courier
    /// did not learn that their apps were told.
    async fn drop_settled(&mut self, awaited: &BTreeSet<OutcallId>) -> Result<bool, Error> {
        let gone = self.brought.iter().filter(|(id, _)| !awaited.contains(id));
        let gone: Vec<_> = gone
            .map(|(_, mail)| (mail.posted.id(), mail.home.clone()))
            .collect();
        if gone.is_empty() {
            return Ok(false);
        }
        self.told.extend(self.outbox.settled(&gone).await?);
        self.brought.retain(|id, _| awaited.contains(id));
        Ok(true)
    }

    /// Brings those of `awaited` that are not in the mailbox.
    async fn bring(&mut self, awaited: &BTreeSet<OutcallId>) -> Result<bool, Error> {
        let before = self.brought.len();
        let left = awaited.iter().filter(|id| !self.brought.contains_key(id));
        let left: Vec<_> = left.copied().collect();
        if left.is_empty() {
            return Ok(false);
        }
        // The mailbox never takes two mails of one number.
        self.outbox.firm().await?;
        let mut batch = Batch::default();
        for id in left {
            let Some(sent) = self.outbox.awaited(id) else {
                continue;
            };
            let Some((mail, brought)) = sent.outcall().mail().zip(Brought::of(&sent)) else {
                continue;
            };
            let letter = Letter::new(brought.posted.id(), brought.home.clone(), mail.request());
            batch.add((id, brought), letter);
            if batch.is_full() {
                let full = std::mem::take(&mut batch);
                self.brought.extend(full.go_to(&self.mailbox).await?);
            }
        }
        self.brought.extend(batch.go_to(&self.mailbox).await?);
        Ok(self.brought.len() > before)
    }

    /// Gives up the mails that waited too long.
    async fn expire(&self, now: Deadline) -> Result<(), Error> {
        for mail in self.brought.values() {
            if mail.posted.until().has_passed(now) {
                self.mailbox.expire(mail.posted.id(), &mail.home).await?;
            }
        }
        Ok(())
    }

    /// Tells the apps of the mails that ended.
    async fn tell(&mut self) -> Result<bool, Error> {
        let front = self.brought.iter().take(MOST_ENDS);
        let front: Vec<_> = front.map(|(id, mail)| (*id, mail.posted.id())).collect();
        if front.is_empty() {
            return Ok(false);
        }
        let mails: Vec<_> = front.iter().map(|(_, mail)| *mail).collect();
        let ends = self.mailbox.came_of(&mails).await?;
        let telling = front.into_iter().zip(ends).filter_map(|((id, mail), end)| {
            let came = end?;
            let sent = self.outbox.awaited(id)?;
            let mailed = Mailed::new(mail, Call::handling(&sent).home(), came);
            let outcalled = mailed.outcalled(id, sent.outcall().mail()?);
            let telling = self.outbox.tell(sent, outcalled);
            Some(async move { (telling.await == Told::Settled).then_some((id, mail)) })
        });
        let settled = join_all(telling).await;
        let mut moved = false;
        for (id, mail) in settled.into_iter().flatten() {
            let _brought = self.brought.remove(&id);
            moved |= self.told.insert(mail);
        }
        Ok(moved)
    }

    /// Has the mailbox forget the mails whose apps were told.
    async fn forget(&mut self) -> Result<(), Error> {
        if self.told.is_empty() {
            return Ok(());
        }
        let told: Vec<_> = self.told.iter().copied().collect();
        // A shard that awaits an answer again finds it.
        self.outbox.firm().await?;
        self.mailbox.forget(&told).await?;
        self.told.clear();
        Ok(())
    }
}
