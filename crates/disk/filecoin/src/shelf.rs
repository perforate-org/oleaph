//! The files of one set of pieces.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use hyper::body::Bytes;
use oleaph_fetch::Fetcher;
use oleaph_vault::{Ranged, Vault};
use parking_lot::Mutex;

use crate::abi::{Value, Word, encode};
use crate::chain::{Chain, Listed, Named, Set};
use crate::label::{LABEL, Label};
use crate::piece::PieceCid;
use crate::provider::{Outcome, Provider, Sent, Span};
use crate::site::{Account, Site};

/// Under which key the chain tells people the name of a set of files.
const NAMED: &str = "oleaph";

/// How many files are added at once: each time costs a fee, and the provider
/// forgets what it was handed and is not added.
const BATCH: usize = 32;

/// How long a file waits for others to be added with.
const WAITS: Duration = Duration::from_secs(600);

/// How many files are removed at once.
const REMOVED: usize = 100;

/// How long what the chain said holds: about as long as a block takes.
const FRESH: Duration = Duration::from_secs(30);

/// How long to wait between two looks whether the chain did something.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 5_000 });

/// How long the chain may take to do something: many times what it does.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 1_800 });

/// How many labels are read at once.
const ABREAST: usize = 16;

/// Files that a provider on Filecoin keeps, for whoever pays.
///
/// What was put is with the provider at once, but on the chain only once it is
/// [settled](Ranged::settle): files are added some at a time, as each time
/// costs a fee. Until then the provider need not keep them.
///
/// A file put under the name of another comes before it. The other stays until
/// both are removed, as whoever puts files may have no key that removes any.
#[derive(Debug)]
pub struct Filecoin {
    site: Site,
    account: Account,
    fetcher: Arc<Fetcher>,
    /// Those who are asked, once the chain said where they are.
    asked: OnceLock<Asked>,
    /// Held while anything is put or looked for, so that files are added in
    /// the order in which they were put.
    known: Mutex<Known>,
}

/// Who is asked about the files.
#[derive(Debug)]
struct Asked {
    chain: Chain,
    listed: Listed,
    provider: Provider,
}

/// What is known of the files.
#[derive(Debug, Default)]
struct Known {
    /// The set of the files, once there is one.
    set: Option<Set>,
    /// The pieces in it, and when the chain was asked.
    pieces: Option<(Instant, Vec<(u64, PieceCid)>)>,
    /// The labels that were read.
    labels: BTreeMap<PieceCid, Label>,
    /// What the provider was handed, to be added, in order.
    waiting: Vec<(Instant, PieceCid)>,
    /// The numbers of the pieces to be removed, in order.
    leaving: Vec<u64>,
}

impl Known {
    /// The pieces that lie there, or are about to, in the order in which they
    /// were put.
    fn pieces(&self) -> impl DoubleEndedIterator<Item = (Option<u64>, &PieceCid)> {
        let there = self.pieces.iter().flat_map(|(_, pieces)| pieces);
        let there = there.filter(|(number, _)| !self.leaving.contains(number));
        let there = there.map(|(number, piece)| (Some(*number), piece));
        there.chain(self.waiting.iter().map(|(_, piece)| (None, piece)))
    }

    /// The files of these, and their labels.
    fn files(&self) -> impl DoubleEndedIterator<Item = (Option<u64>, &PieceCid, &Label)> {
        let labelled = |(number, piece)| Some((number, piece, self.labels.get(piece)?));
        self.pieces().filter_map(labelled)
    }

    /// The file `name` in `folder`: the one that was put last.
    fn file(&self, folder: &str, name: &str) -> Option<PieceCid> {
        let mut files = self.files().rev();
        let found = files.find(|(_, _, label)| label.folder == folder && label.name == name);
        found.map(|(_, piece, _)| *piece)
    }
}

impl Filecoin {
    /// The files at `site`, those of `account`. No one is asked before one is
    /// put or looked for.
    ///
    /// # Errors
    ///
    /// When no thread can be started to ask others from.
    pub fn open(site: Site, account: Account) -> io::Result<Self> {
        Ok(Self {
            fetcher: Arc::new(Fetcher::new("filecoin")?),
            site,
            account,
            asked: OnceLock::new(),
            known: Mutex::default(),
        })
    }

    /// Those to ask.
    fn asked(&self) -> io::Result<&Asked> {
        if let Some(asked) = self.asked.get() {
            return Ok(asked);
        }
        let node = self.account.node(self.site.network()).to_owned();
        let chain = Chain::open(Arc::clone(&self.fetcher), self.site.network(), node)?;
        let listed = chain.provider(self.site.provider())?;
        let provider = Provider::new(Arc::clone(&self.fetcher), listed.url.clone());
        let asked = Asked {
            chain,
            listed,
            provider,
        };
        // Whoever else asked meanwhile was told the same.
        Ok(self.asked.get_or_init(|| asked))
    }

    fn chain(&self) -> io::Result<&Chain> {
        Ok(&self.asked()?.chain)
    }

    fn provider(&self) -> io::Result<&Provider> {
        Ok(&self.asked()?.provider)
    }

    /// The set of the files, or the number that it is to have.
    fn named(&self, known: &mut Known) -> io::Result<Named> {
        if let Some(set) = known.set {
            return Ok(Named::There(set));
        }
        let (payer, provider) = (self.account.payer(), self.site.provider());
        let named = self.chain()?.named(payer, provider, self.site.name())?;
        if let Named::There(set) = named {
            known.set = Some(set);
        }
        Ok(named)
    }

    /// The set of the files, if there is one.
    fn set(&self, known: &mut Known) -> io::Result<Option<Set>> {
        Ok(match self.named(known)? {
            Named::There(set) => Some(set),
            Named::Free(_) => None,
        })
    }

    /// Has `known` know the files as they are now, or were a moment ago.
    fn look(&self, known: &mut Known) -> io::Result<()> {
        let ago = known.pieces.as_ref().map(|(looked, _)| looked.elapsed());
        if ago.is_none_or(|ago| ago >= FRESH) {
            let looked = Instant::now();
            let set = self.set(known)?;
            let pieces = set.map(|set| self.chain()?.pieces(set.id)).transpose()?;
            known.pieces = Some((looked, pieces.unwrap_or_default()));
        }
        let unread = |(_, piece): (_, &PieceCid)| !known.labels.contains_key(piece);
        let unread: Vec<PieceCid> = known
            .pieces()
            .filter(|file| unread(*file))
            .map(|(_, piece)| *piece)
            .collect();
        for some in unread.chunks(ABREAST) {
            known.labels.extend(self.labels(some)?);
        }
        Ok(())
    }

    /// The labels of `pieces`, read at once, of those that have one.
    fn labels(&self, pieces: &[PieceCid]) -> io::Result<Vec<(PieceCid, Label)>> {
        let unread = pieces.iter().map(|piece| (piece, Ok(None)));
        let mut labels: Vec<_> = unread.collect();
        thread::scope(|scope| {
            for (piece, label) in &mut labels {
                let _reading = scope.spawn(|| *label = self.label(piece));
            }
        });
        let read = labels
            .into_iter()
            .map(|(piece, label)| Ok(label?.map(|label| (*piece, label))));
        read.filter_map(io::Result::transpose).collect()
    }

    /// The label of `piece`, unless the provider lost it or it is no file of
    /// ours.
    fn label(&self, piece: &PieceCid) -> io::Result<Option<Label>> {
        let len = u64::try_from(LABEL).map_err(io::Error::other)?;
        let bytes = self.provider()?.read(piece, Some((0, len)))?;
        Ok(bytes.and_then(|bytes| Label::read(&bytes).ok()))
    }

    /// The piece of the file `name` in `folder`.
    fn file(&self, folder: &str, name: &str) -> io::Result<Option<PieceCid>> {
        self.find(|known| known.file(folder, name))
    }

    /// Has the chain know the files that wait for it. When it fails, they are
    /// as good as not put.
    fn add(&self, known: &mut Known) -> io::Result<()> {
        let waiting = std::mem::take(&mut known.waiting);
        let pieces: Vec<PieceCid> = waiting.into_iter().map(|(_, piece)| piece).collect();
        let Some(last) = pieces.last() else {
            return Ok(());
        };
        let domain = self.site.network().domain();
        let nonce = any()?;
        known.pieces = None;
        let word = match self.named(known)? {
            Named::There(set) => {
                let permit = self
                    .account
                    .sign(|signer| domain.add(signer, set.number, nonce, &pieces))?;
                self.provider()?.add(set.id, &pieces, &permit)?
            }
            Named::Free(number) => {
                let about = [(NAMED, self.site.name())];
                let parties = (self.account.payer(), self.asked()?.listed.payee);
                let permits = self.account.sign(|signer| {
                    [
                        domain.create(signer, parties, number, &about),
                        domain.add(signer, number, nonce, &pieces),
                    ]
                })?;
                let permit = encode(&permits.map(Value::Bytes));
                self.provider()?.create(domain.contract, &pieces, &permit)?
            }
        };
        self.wait(Some(&word), || {
            let set = self.set(known)?;
            set.map_or(Ok(false), |set| self.chain()?.has(set.id, last))
        })
    }

    /// Has the chain remove the files that are to leave.
    fn clear(&self, known: &mut Known) -> io::Result<()> {
        let leaving = std::mem::take(&mut known.leaving);
        if leaving.is_empty() {
            return Ok(());
        }
        known.pieces = None;
        let set = self.set(known)?;
        let set = set.ok_or_else(|| io::Error::other("the set of files is gone"))?;
        let domain = self.site.network().domain();
        for some in leaving.chunks(REMOVED) {
            let permit = self
                .account
                .sign(|signer| domain.remove(signer, set.number, some))?;
            self.provider()?.remove(set.id, some, &permit)?;
            self.wait(None, || {
                let there = self.chain()?.pieces(set.id)?;
                Ok(!there.iter().any(|(number, _)| some.contains(number)))
            })?;
        }
        Ok(())
    }

    /// Waits until `done` says that the chain did what it was asked, of which
    /// the provider may have said what it `sent`.
    fn wait(
        &self,
        sent: Option<&Sent>,
        mut done: impl FnMut() -> io::Result<bool>,
    ) -> io::Result<()> {
        let begun = Instant::now();
        while !done()? {
            // Whatever the provider says else, the chain decides.
            let outcome = sent.map(|sent| self.provider()?.outcome(sent));
            if matches!(outcome, Some(Ok(Outcome::Refused))) {
                return Err(io::Error::other(format!(
                    "{}: the chain refused the files: is there enough money, and may the key add files?",
                    self.site
                )));
            }
            if PATIENCE.checked_sub(begun.elapsed()).is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{}: the chain has not done it yet", self.site),
                ));
            }
            thread::sleep(PAUSE);
        }
        Ok(())
    }

    /// What `each` finds in what is known of the files as they are now.
    fn find<T>(&self, each: impl FnOnce(&Known) -> T) -> io::Result<T> {
        let mut known = self.known.lock();
        self.look(&mut known)?;
        Ok(each(&known))
    }
}

/// Whether so many files as wait are to be added, of which the first waited so
/// long.
fn is_due(waiting: usize, first: Duration) -> bool {
    waiting >= BATCH || first >= WAITS
}

impl Vault for Filecoin {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.account.sign(|_| ())?;
        let label = Label {
            folder: folder.to_owned(),
            name: name.to_owned(),
            put: SystemTime::now(),
        };
        let bytes = label.piece(bytes)?;
        let piece = PieceCid::of(&bytes);
        let piece = piece.ok_or_else(|| io::Error::other("the file is too long"))?;
        let mut known = self.known.lock();
        self.provider()?.park(&piece, &Bytes::from(bytes))?;
        let _new = known.labels.insert(piece, label);
        known.waiting.push((Instant::now(), piece));
        let first = known.waiting.first().map(|(since, _)| since.elapsed());
        if is_due(known.waiting.len(), first.unwrap_or_default()) {
            self.add(&mut known)?;
        }
        drop(known);
        Ok(())
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(piece) = self.file(folder, name)? else {
            return Ok(None);
        };
        let Some(mut bytes) = self.provider()?.read(&piece, None)? else {
            return Ok(None);
        };
        if PieceCid::of(&bytes) != Some(piece) || bytes.len() < LABEL {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not {piece}", self.provider()?.place(&piece)),
            ));
        }
        drop(bytes.drain(..LABEL));
        Ok(Some(bytes))
    }

    fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        Ok(self.file(folder, name)?.is_some())
    }

    fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let names: BTreeSet<String> = self.find(|known| {
            let names = known.files().map(|(_, _, label)| label.within(folder));
            names.flatten().map(str::to_owned).collect()
        })?;
        Ok(names.into_iter().collect())
    }

    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
        let last: BTreeMap<String, SystemTime> = self.find(|known| {
            let labels = known.files().map(|(_, _, label)| label);
            let there = labels.filter(|label| label.folder == folder);
            there.map(|label| (label.name.clone(), label.put)).collect()
        })?;
        Ok(last.into_iter().collect())
    }

    fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
        self.account.sign(|_| ())?;
        let mut known = self.known.lock();
        self.look(&mut known)?;
        let named = |label: &Label| label.folder == folder && label.name == name;
        let (landed, parked): (Vec<_>, Vec<_>) = known
            .files()
            .filter(|(_, _, label)| named(label))
            .map(|(number, piece, _)| (number, *piece))
            .partition(|(number, _)| number.is_some());
        known
            .leaving
            .extend(landed.into_iter().filter_map(|(number, _)| number));
        known
            .waiting
            .retain(|(_, piece)| !parked.iter().any(|(_, other)| other == piece));
        drop(known);
        Ok(())
    }

    fn place(&self, folder: &str, name: &str) -> String {
        format!("{}: {folder}/{name}", self.site)
    }
}

impl Ranged for Filecoin {
    fn part(&self, folder: &str, name: &str, (start, len): Span) -> io::Result<Option<Vec<u8>>> {
        let Some(piece) = self.file(folder, name)? else {
            return Ok(None);
        };
        if len == 0 {
            return Ok(Some(Vec::new()));
        }
        let label = u64::try_from(LABEL).map_err(io::Error::other)?;
        self.provider()?
            .read(&piece, Some((start.saturating_add(label), len)))
    }

    fn settle(&self) -> io::Result<()> {
        let mut known = self.known.lock();
        self.add(&mut known)?;
        self.clear(&mut known)
    }

    /// From then on the provider is paid out of what was laid aside for that,
    /// for about a month, and may let the files go after it.
    fn paid(&self) -> io::Result<Option<SystemTime>> {
        let until = self.chain()?.paid(self.account.payer())?;
        Ok(until.and_then(|epoch| self.site.network().time(epoch)))
    }
}

/// A number that none was before.
fn any() -> io::Result<Word> {
    let mut any = Word::default();
    getrandom::fill(&mut any).map_err(io::Error::other)?;
    Ok(any)
}

#[cfg(test)]
mod tests;
