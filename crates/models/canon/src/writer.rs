//! Writes the answers to many requests at once.

use std::{collections::VecDeque, fmt};

use crate::{Digest, Engine, Failed, Part, Place, Sampling, Token};

/// A request to go on with a text.
#[derive(Debug)]
pub struct Asked {
    prompt: Vec<Token>,
    most: usize,
    ends: Vec<Token>,
    sampling: Sampling,
    draft: Vec<Token>,
    listener: Option<Listener>,
}

/// Hears each token of an answer, and says whether it is the last.
struct Listener(Box<dyn FnMut(Token) -> Hears + Send>);

/// Nothing of it.
impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Listener(..)")
    }
}

/// Whether an answer goes on after a token that was heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hears {
    /// As far as the listener is concerned.
    More,
    /// It ends with this token.
    Enough,
}

impl Asked {
    /// Asks for what comes after `prompt`, up to the first of `ends` and at most
    /// `most` tokens.
    #[must_use]
    pub const fn new(
        prompt: Vec<Token>,
        most: usize,
        ends: Vec<Token>,
        sampling: Sampling,
    ) -> Self {
        Self {
            prompt,
            most,
            ends,
            sampling,
            draft: Vec::new(),
            listener: None,
        }
    }

    /// Ends the answer, as [`Ended::Stopped`], with the token that `listener`
    /// heard enough with. It hears them in order, each once.
    #[must_use]
    pub fn heard_by(self, listener: impl FnMut(Token) -> Hears + Send + 'static) -> Self {
        Self {
            listener: Some(Listener(Box::new(listener))),
            ..self
        }
    }

    /// With what another says the answer is. The answer does not depend on it,
    /// but it is found several times faster as far as the other is right.
    #[must_use]
    pub fn with_draft(self, draft: Vec<Token>) -> Self {
        Self { draft, ..self }
    }
}

/// Why a request is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// There is nothing to go on with.
    #[error("the prompt is empty")]
    Empty,
    /// No token may be written.
    #[error("an answer has at least one token")]
    Nothing,
    /// The prompt leaves no room for an answer.
    #[error("the model takes texts of at most {most} tokens, and the prompt has {has}")]
    #[non_exhaustive]
    Long {
        /// The tokens that a text may have.
        most: usize,
        /// Those of the prompt.
        has: usize,
    },
    /// The model does not know this token.
    #[error("the model has no token {}", .0.number())]
    Unknown(Token),
}

/// Which of the requests to a [`Writer`] it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticket(u64);

/// Why an answer ends where it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ended {
    /// With a token that ends it, or that was enough for who hears it.
    Stopped,
    /// It has as many tokens as it may.
    Full,
}

/// How an answer went on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrote {
    ticket: Ticket,
    tokens: Vec<Token>,
    end: Option<(Ended, Digest)>,
}

impl Wrote {
    /// The request that it answers.
    #[must_use]
    pub const fn ticket(&self) -> Ticket {
        self.ticket
    }

    /// The tokens that were added.
    #[must_use]
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    /// If the answer is complete, why it ends, and the digest of all keys and
    /// values behind it: whoever computed another number anywhere has another.
    #[must_use]
    pub const fn end(&self) -> Option<(Ended, Digest)> {
        self.end
    }
}

/// An answer that is being written.
#[derive(Debug)]
struct Open {
    ticket: Ticket,
    asked: Asked,
    /// The prompt and what was answered.
    text: Vec<Token>,
    /// How many of the text's tokens were read.
    read: usize,
    /// The tokens that the text may have.
    longest: usize,
}

/// Writes the answers to many requests at once with an engine: each comes out as
/// it would alone.
#[derive(Debug)]
pub struct Writer<E> {
    engine: E,
    /// The answer at each of the engine's places.
    open: Vec<Option<Open>>,
    waiting: VecDeque<Open>,
    next: u64,
}

impl<E: Engine> Writer<E> {
    /// With nothing to write.
    #[must_use]
    pub fn new(engine: E) -> Self {
        Self {
            open: (0..engine.places()).map(|_| None).collect(),
            waiting: VecDeque::new(),
            next: 0,
            engine,
        }
    }

    /// What it writes with.
    #[must_use]
    pub const fn engine(&self) -> &E {
        &self.engine
    }

    /// Takes a request: [`step`](Self::step) tells how it goes on.
    ///
    /// # Errors
    ///
    /// As [`Refused`] says.
    pub fn ask(&mut self, asked: Asked) -> Result<Ticket, Refused> {
        let (most, has) = (self.engine.context(), asked.prompt.len());
        if has == 0 {
            return Err(Refused::Empty);
        }
        if asked.most == 0 {
            return Err(Refused::Nothing);
        }
        if has >= most {
            return Err(Refused::Long { most, has });
        }
        let unknown = |token: &&Token| !self.engine.knows(**token);
        if let Some(&token) = asked.prompt.iter().chain(&asked.draft).find(unknown) {
            return Err(Refused::Unknown(token));
        }
        let ticket = Ticket(self.next);
        self.next = self.next.wrapping_add(1);
        self.waiting.push_back(Open {
            ticket,
            text: asked.prompt.clone(),
            read: 0,
            longest: has.saturating_add(asked.most).min(most),
            asked,
        });
        Ok(ticket)
    }

    /// Drops a request that nobody waits for any more.
    pub fn forget(&mut self, ticket: Ticket) {
        self.waiting.retain(|open| open.ticket != ticket);
        for open in &mut self.open {
            let _dropped = open.take_if(|open| open.ticket == ticket);
        }
    }

    /// Whether there is nothing to write.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.waiting.is_empty() && self.open.iter().all(Option::is_none)
    }

    /// Reads a batch: first the last token of each answer that only waits for
    /// its next, then of the other texts what there is room for, the oldest
    /// first. Tells which answers went on.
    ///
    /// # Errors
    ///
    /// If the engine fails. All requests are then forgotten.
    pub fn step(&mut self) -> Result<Vec<Wrote>, Failed> {
        let wrote = self.read();
        if wrote.is_err() {
            self.waiting.clear();
            self.open.fill_with(|| None);
        }
        wrote
    }

    fn read(&mut self) -> Result<Vec<Wrote>, Failed> {
        for (at, open) in self.open.iter_mut().enumerate() {
            if open.is_none() {
                *open = self.waiting.pop_front();
                self.engine.keep(Place::new(at), 0);
            }
        }
        let mut turns: Vec<_> = (0..)
            .map(Place::new)
            .zip(&mut self.open)
            .filter_map(|(place, open)| Some((place, open.as_mut()?)))
            .collect();
        turns.sort_by_key(|(_, open)| (open.unread().min(2), open.ticket));
        let mut room = self.engine.batch();
        let parts: Vec<_> = turns
            .into_iter()
            .map_while(|(place, open)| {
                let tokens = open.next(room);
                room = room.saturating_sub(tokens.len());
                (!tokens.is_empty()).then_some((place, open, tokens))
            })
            .collect();
        let read: Vec<_> = parts
            .iter()
            .map(|(place, open, tokens)| {
                let picks = open.picks(tokens.len());
                Part::new(*place, tokens, picks, open.asked.sampling)
            })
            .collect();
        let picked = self.engine.read(&read)?;
        let mut wrote = Vec::new();
        for ((place, open, tokens), own) in parts.into_iter().zip(picked) {
            let (added, ended) = open.take(tokens.len(), &own);
            self.engine.keep(place, open.read);
            let end = ended
                .map(|ended| Ok((ended, self.engine.memory(place)?)))
                .transpose()?;
            if !added.is_empty() {
                wrote.push(Wrote {
                    ticket: open.ticket,
                    tokens: added,
                    end,
                });
            }
        }
        for done in wrote.iter().filter(|wrote| wrote.end.is_some()) {
            self.forget(done.ticket);
        }
        Ok(wrote)
    }
}

impl Open {
    /// How many tokens of the text and of its draft were not read.
    fn unread(&self) -> usize {
        self.text
            .len()
            .saturating_add(self.ahead().len())
            .saturating_sub(self.read)
    }

    /// What the draft says comes after the text: nothing once it was wrong.
    fn ahead(&self) -> &[Token] {
        let answer = self.text.get(self.asked.prompt.len()..).unwrap_or_default();
        let ahead = self.asked.draft.strip_prefix(answer).unwrap_or_default();
        // The last token of a text is not read.
        let room = self
            .longest
            .saturating_sub(self.text.len())
            .saturating_sub(1);
        ahead.get(..room).unwrap_or(ahead)
    }

    /// At most `room` of the tokens that were not read.
    fn next(&self, room: usize) -> Vec<Token> {
        let all = self.text.iter().chain(self.ahead());
        all.skip(self.read).take(room).copied().collect()
    }

    /// After how many of the next `count` tokens one is picked: from the text's
    /// last on.
    const fn picks(&self, count: usize) -> usize {
        let to = self.read.saturating_add(count);
        to.saturating_sub(self.text.len().saturating_sub(1))
    }

    /// Takes the tokens `picked` once `count` were read: each that follows
    /// what is right. Gives those that were added, and why the answer ends, if
    /// it does.
    fn take(&mut self, count: usize, picked: &[Token]) -> (Vec<Token>, Option<Ended>) {
        let guessed: Vec<Token> = self.ahead().to_vec();
        self.read = self.read.saturating_add(count);
        let mut added = Vec::new();
        let mut ended = None;
        for (at, &token) in picked.iter().enumerate() {
            added.push(token);
            self.text.push(token);
            let listener = self.asked.listener.as_mut();
            let heard = listener.map_or(Hears::More, |Listener(hears)| hears(token));
            if self.asked.ends.contains(&token) || heard == Hears::Enough {
                ended = Some(Ended::Stopped);
            } else if self.text.len() >= self.longest {
                ended = Some(Ended::Full);
            }
            if ended.is_some() || guessed.get(at) != Some(&token) {
                break;
            }
        }
        // What was read of a draft that was wrong, or after the end, is undone.
        self.read = self.read.min(self.text.len().saturating_sub(1));
        (added, ended)
    }
}
