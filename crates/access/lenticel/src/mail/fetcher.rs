//! Fetching what the apps of another space ask of a daemon, and telling them
//! what came of it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::future::{join, join_all};
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use oleaph_client::{Error, Shards};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Dispatch, MailId, Mailed, OutcallId, Unanswered};
use parking_lot::Mutex;
use tokio::time::{Instant, sleep, timeout};

use super::home::{Address, Home};
use super::mailbox::{Letter, OleaphMailbox};
use super::running::{Running, Turns};

/// How many ends one round tells of.
const MOST_ENDS: usize = 32;

/// How long it waits before it asks a shard again that told of no mail at
/// once, as one does that cannot be reached. One that has none answers only
/// after a while.
const PAUSE: Duration = Duration::from_secs(1);

/// The least that a shard with no mail takes to say so.
const WHILE: Duration = Duration::from_millis(500);

/// How often it looks for mails that waited too long, and tells again what
/// the space did not take.
const EVERY: Duration = Duration::from_secs(1);

/// A space whose apps ask something of a daemon, though nobody there may
/// bring it to the daemon's mailbox.
pub trait Senders: Send + Sync {
    /// The space's shards, as far as they are known.
    fn shards(&self) -> Vec<ShardId>;

    /// The first mails of `shard` past `after`, or of all, that await an
    /// answer, in order: none after a while, if there is none. The space
    /// vouches for each.
    fn mails(
        &self,
        shard: ShardId,
        after: Option<OutcallId>,
    ) -> impl Future<Output = Vec<(OutcallId, Dispatch)>> + Send;

    /// Tells the shard that awaits it what came of a mail.
    ///
    /// # Errors
    ///
    /// When it may not have learned it, or cannot now.
    fn tell(&self, mailed: Mailed) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Carries the mails of another space's apps to a daemon, beside its runner.
///
/// It asks each shard of the space for the mails, puts them in the daemon's
/// mailbox, tells the shard how each ended, and then has the mailbox forget
/// it (`specs/mailbox`).
///
/// It may stop anywhere, and another go on, or carry the same meanwhile: the
/// mailbox takes each mail once, and the shard one answer.
#[derive(Debug)]
pub struct Fetcher<S, O> {
    mailbox: OleaphMailbox<S>,
    senders: O,
    /// The space's name.
    space: Box<str>,
    /// The mails it brought that did not end, as far as it knows.
    brought: Mutex<BTreeMap<MailId, Brought>>,
}

/// A mail that is in the mailbox, or was.
#[derive(Debug, Clone)]
struct Brought {
    until: Deadline,
    home: Home,
}

impl<S: Shards + Send + Sync, O: Senders> Fetcher<S, O> {
    /// Carries what the apps of `space`, which `senders` reach, ask, to
    /// `mailbox`.
    #[must_use]
    pub fn new(mailbox: OleaphMailbox<S>, space: &str, senders: O) -> Self {
        Self {
            mailbox,
            senders,
            space: space.into(),
            brought: Mutex::default(),
        }
    }

    /// Carries mails whenever the daemon is `running` here, until it never
    /// will again.
    pub async fn run(self, mut running: Running) {
        while running.begins().await {
            let turns = running.clone();
            let carrying = join(self.fetch(), self.answer(turns));
            tokio::select! {
                ((), ()) = carrying => {}
                () = running.stops() => {}
            }
        }
    }

    /// Brings the mails of every shard, for good.
    async fn fetch(&self) {
        let mut newest: BTreeMap<ShardId, OutcallId> = BTreeMap::new();
        let mut asked = BTreeSet::new();
        let mut asking = FuturesUnordered::new();
        loop {
            let shards = self.senders.shards().into_iter();
            let new = shards.filter(|shard| asked.insert(*shard));
            asking.extend(new.map(|shard| self.ask(shard, newest.get(&shard).copied())));
            let Some((shard, mails)) = asking.next().await else {
                sleep(PAUSE).await;
                continue;
            };
            let _asked = asked.remove(&shard);
            let Some(last) = mails.last().map(|(id, _)| *id) else {
                continue;
            };
            if self.bring(mails).await.is_ok() {
                let _before = newest.insert(shard, last);
            } else {
                sleep(PAUSE).await;
            }
        }
    }

    /// The mails of `shard` past `after`.
    async fn ask(
        &self,
        shard: ShardId,
        after: Option<OutcallId>,
    ) -> (ShardId, Vec<(OutcallId, Dispatch)>) {
        let began = Instant::now();
        let mails = self.senders.mails(shard, after).await;
        if mails.is_empty() && began.elapsed() < WHILE {
            sleep(PAUSE).await;
        }
        (shard, mails)
    }

    /// Puts `mails` in the mailbox. One that waited too long is given up
    /// there: a turn that is at it then cannot end any more.
    async fn bring(&self, mails: Vec<(OutcallId, Dispatch)>) -> Result<(), Error> {
        let (mut letters, mut brought) = (Vec::new(), BTreeMap::new());
        for (_, mail) in mails {
            let (posted, key, request) = mail.into_parts();
            let address = Address::new(&self.space, posted.id(), key);
            let letter = Letter::abroad(address.clone(), &request);
            let waits = Brought {
                until: posted.until(),
                home: Home::Abroad(address),
            };
            let _new = brought.insert(letter.id(), waits);
            letters.push(letter);
        }
        self.mailbox.bring(&letters).await?;
        self.brought.lock().extend(brought);
        self.expire().await
    }

    /// Gives up the mails that waited too long.
    async fn expire(&self) -> Result<(), Error> {
        let now = self.mailbox.now();
        let is_late = |mail: &Brought| mail.until.has_passed(now);
        let late: Vec<_> = self
            .brought
            .lock()
            .iter()
            .filter(|(_, mail)| is_late(mail))
            .map(|(id, mail)| (*id, mail.home.clone()))
            .collect();
        for (id, home) in late {
            self.mailbox.give_up(id, &home).await?;
        }
        Ok(())
    }

    /// Tells the space how its mails end, for good, as soon as a turn of
    /// `running` ends that one started, until none will any more.
    async fn answer(&self, mut running: Running) {
        // An earlier runner may have left some.
        let mut left = Left::Some;
        loop {
            if left == Left::Some || !self.brought.lock().is_empty() {
                // Without an answer it goes on the next time.
                left = self.round().await.unwrap_or(Left::Some);
            }
            if timeout(EVERY, running.turns()).await == Ok(Turns::Over) {
                return;
            }
        }
    }

    /// Does what there is to do now for the mails in the mailbox: whether
    /// some ended that the space was not told of.
    async fn round(&self) -> Result<Left, Error> {
        self.expire().await?;
        self.tell().await
    }

    /// Tells how the mails ended that did, and has the mailbox forget those
    /// the space knows of: whether some are left.
    async fn tell(&self) -> Result<Left, Error> {
        let mut ended = self.mailbox.untold_to(&self.space).await?;
        let mut left = Left::None;
        while !ended.is_empty() {
            let later = ended.split_off(MOST_ENDS.min(ended.len()));
            let telling = ended.into_iter().map(|(id, mailed)| async move {
                let told = self.tell_one(mailed).await;
                told.is_ok().then_some(id)
            });
            let ends = join_all(telling).await;
            let many = ends.len();
            let told: Vec<_> = ends.into_iter().flatten().collect();
            if told.is_empty() {
                // It is no better with the rest, most likely.
                return Ok(Left::Some);
            }
            self.mailbox.forget(&told).await?;
            self.brought.lock().retain(|id, _| !told.contains(id));
            if told.len() < many {
                left = Left::Some;
            }
            ended = later;
        }
        Ok(left)
    }

    /// Tells what came of one: that there was too much to tell, if there was.
    async fn tell_one(&self, mailed: Mailed) -> Result<(), Error> {
        let less = Mailed::new(
            mailed.id(),
            mailed.home().to_vec(),
            Err(Unanswered::TooLarge),
        );
        match self.senders.tell(mailed).await {
            Err(Error::TooLarge) => self.senders.tell(less).await,
            told => told,
        }
    }
}

/// Whether mails ended that the space was not told of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    Some,
    None,
}
