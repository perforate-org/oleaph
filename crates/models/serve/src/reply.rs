//! What a model answers, in the parts that a client is told apart.

use std::{mem, sync::Arc};

use oleaph_canon::Token;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::talk::{Sign, Talk};

/// A piece of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// More of what the model thinks before it answers.
    Thought(String),
    /// More of what it says.
    Said(String),
    /// A call of a function, which the client is to make.
    Call {
        /// The function.
        name: String,
        /// What it is given, in JSON.
        arguments: String,
    },
}

/// Whether an answer goes on after a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Heard {
    /// It does.
    More,
    /// It said one of the texts that it is to stop at.
    Stop,
}

/// What the tokens that come are part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Thought,
    Said,
    Call,
}

/// Whether a part said something yet: the lines left free before it are not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Begun {
    Not,
    Is,
}

/// Whether a model was given functions which it may ask to have called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Calls {
    /// It was.
    May,
    /// It was given none: whatever it says is text.
    Never,
}

/// An answer, as its tokens come.
#[derive(Debug, Clone)]
pub(crate) struct Reply {
    talk: Arc<Talk>,
    calls: Calls,
    stops: Vec<String>,
    part: Part,
    begun: Begun,
    /// Tokens that do not make whole characters yet.
    open: Vec<Token>,
    /// What was not told yet: it may be the beginning of a text to stop at, or
    /// lines left free at the end of a part. Of a call, all of it.
    held: String,
}

/// A call, as models write it.
#[derive(Deserialize)]
struct Called<'text> {
    name: String,
    #[serde(borrow)]
    arguments: Option<&'text RawValue>,
}

impl Reply {
    /// What the model of `talk` says after `prompt`, up to the first of `stops`.
    pub(crate) fn new(talk: Arc<Talk>, prompt: &[Token], calls: Calls, stops: Vec<String>) -> Self {
        // Some templates begin the thoughts themselves.
        let signs = prompt.iter().rev().filter_map(|&token| talk.sign(token));
        let mut thinking = signs.filter(|sign| matches!(sign, Sign::Thinks | Sign::Thought));
        let part = if thinking.next() == Some(Sign::Thinks) {
            Part::Thought
        } else {
            Part::Said
        };
        Self {
            talk,
            calls,
            stops,
            part,
            begun: Begun::Not,
            open: Vec::new(),
            held: String::new(),
        }
    }

    /// Takes the next token, and adds what it says to `pieces`.
    ///
    /// # Errors
    ///
    /// If the tokenizer does not know it.
    pub(crate) fn take(
        &mut self,
        token: Token,
        pieces: &mut Vec<Piece>,
    ) -> tokenizers::Result<Heard> {
        let next = match (self.part, self.talk.sign(token)) {
            (Part::Said, Some(Sign::Thinks)) if self.begun == Begun::Not => Part::Thought,
            (Part::Said, Some(Sign::Calls)) if self.calls == Calls::May => Part::Call,
            (Part::Thought, Some(Sign::Thought)) | (Part::Call, Some(Sign::Called)) => Part::Said,
            (Part::Thought | Part::Said | Part::Call, _) => {
                self.open.push(token);
                let text = self.talk.text(&self.open)?;
                if text.ends_with(char::REPLACEMENT_CHARACTER) {
                    return Ok(Heard::More);
                }
                self.open.clear();
                return Ok(self.hear(&text, pieces));
            }
        };
        let heard = self.rest(pieces)?;
        if heard == Heard::More {
            self.end(pieces);
            self.part = next;
            self.begun = Begun::Not;
        }
        Ok(heard)
    }

    /// Adds what was still held to `pieces`, as no more tokens come.
    ///
    /// # Errors
    ///
    /// As [`take`](Self::take).
    pub(crate) fn finish(&mut self, pieces: &mut Vec<Piece>) -> tokenizers::Result<Heard> {
        let heard = self.rest(pieces)?;
        if heard == Heard::More {
            match self.part {
                Part::Said => {
                    let held = mem::take(&mut self.held);
                    self.tell(held, pieces);
                }
                Part::Thought | Part::Call => self.end(pieces),
            }
        }
        Ok(heard)
    }

    /// Takes the tokens that made no whole characters for what they are.
    fn rest(&mut self, pieces: &mut Vec<Piece>) -> tokenizers::Result<Heard> {
        let text = self.talk.text(&mem::take(&mut self.open))?;
        Ok(self.hear(&text, pieces))
    }

    /// Takes more text of the part.
    fn hear(&mut self, text: &str, pieces: &mut Vec<Piece>) -> Heard {
        let text = match self.begun {
            Begun::Not => text.trim_start_matches('\n'),
            Begun::Is => text,
        };
        if text.is_empty() {
            return Heard::More;
        }
        self.begun = Begun::Is;
        self.held.push_str(text);
        let stops: &[String] = match self.part {
            Part::Call => return Heard::More,
            Part::Thought => &[],
            Part::Said => &self.stops,
        };
        let found = stops
            .iter()
            .filter_map(|stop| self.held.find(stop.as_str()));
        if let Some(at) = found.min() {
            self.held.truncate(at);
            let held = mem::take(&mut self.held);
            self.tell(held, pieces);
            return Heard::Stop;
        }
        let lines = self.held.trim_end_matches('\n').len();
        let sure = stops
            .iter()
            .filter_map(|stop| begins(&self.held, stop))
            .fold(lines, usize::min);
        let held = self.held.split_off(sure);
        let told = mem::replace(&mut self.held, held);
        self.tell(told, pieces);
        Heard::More
    }

    /// Ends the part, without the lines left free after it.
    fn end(&mut self, pieces: &mut Vec<Piece>) {
        let held = mem::take(&mut self.held);
        match self.part {
            Part::Call => pieces.push(match serde_json::from_str::<Called<'_>>(&held) {
                Ok(Called { name, arguments }) => Piece::Call {
                    name,
                    arguments: arguments.map_or("{}", RawValue::get).to_owned(),
                },
                // Something else, then: the client sees what.
                Err(_) => Piece::Said(held),
            }),
            Part::Thought | Part::Said => {
                self.tell(held.trim_end_matches('\n').to_owned(), pieces);
            }
        }
    }

    /// Adds `text` of the part to `pieces`.
    fn tell(&self, text: String, pieces: &mut Vec<Piece>) {
        if !text.is_empty() {
            pieces.push(match self.part {
                Part::Thought => Piece::Thought(text),
                Part::Said | Part::Call => Piece::Said(text),
            });
        }
    }
}

/// Where `stop` may begin in `text`, with the rest of it to come.
fn begins(text: &str, stop: &str) -> Option<usize> {
    let places = text.char_indices().map(|(at, _)| at);
    places
        .filter(|&at| text.len().saturating_sub(at) < stop.len())
        .find(|&at| text.get(at..).is_some_and(|end| stop.starts_with(end)))
}
