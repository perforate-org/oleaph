//! What the tokens of a model mean.

use oleaph_canon::Token;
use tokenizers::Tokenizer;

/// What a text that someone wrote has after the first character of what would
/// be a special token, until it is encoded: a code point that is no character.
const MARK: char = '\u{fdd0}';

/// The tokenizer of a model.
#[derive(Debug)]
pub(crate) struct Words {
    tokenizer: Tokenizer,
    specials: Vec<Special>,
}

/// A token that no text stands for, such as the one that ends a message.
#[derive(Debug)]
struct Special {
    token: Token,
    name: String,
    /// Its name, where someone wrote it.
    marked: String,
}

impl Words {
    /// Of the file `tokenizer.json`.
    pub(crate) fn new(file: &[u8]) -> tokenizers::Result<Self> {
        let mut tokenizer = Tokenizer::from_bytes(file)?;
        // What is between special tokens has none.
        tokenizer.set_encode_special_tokens(true);
        let specials = tokenizer
            .get_added_tokens_decoder()
            .into_iter()
            .filter(|(_, added)| added.special);
        let mut specials: Vec<_> = specials
            .filter_map(|(number, added)| {
                let first = added.content.chars().next()?;
                let rest = added.content.get(first.len_utf8()..)?;
                Some(Special {
                    token: Token::new(number),
                    marked: format!("{first}{MARK}{rest}"),
                    name: added.content,
                })
            })
            .collect();
        specials.sort_by_key(|special| special.token);
        Ok(Self {
            tokenizer,
            specials,
        })
    }

    /// The token called `name`.
    pub(crate) fn named(&self, name: &str) -> Option<Token> {
        self.tokenizer.token_to_id(name).map(Token::new)
    }

    /// `text`, which someone wrote, so that [`encode`](Self::encode) finds no
    /// special token in it: nobody can end their own message and begin one of
    /// another.
    pub(crate) fn marked(&self, text: &str) -> String {
        let specials = self.specials.iter();
        specials.fold(text.to_owned(), |text, special| {
            text.replace(&special.name, &special.marked)
        })
    }

    /// The tokens of `text`.
    pub(crate) fn encode(&self, text: &str) -> tokenizers::Result<Vec<Token>> {
        let mut found: Vec<_> = self
            .specials
            .iter()
            .flat_map(|special| {
                let places = text.match_indices(special.name.as_str());
                places.map(move |(at, name)| (at, name.len(), special.token))
            })
            .collect();
        // Where two begin at one place, the longer is meant.
        found.sort_by_key(|&(at, length, _)| (at, std::cmp::Reverse(length)));
        let mut tokens = Vec::new();
        let mut from = 0;
        for (at, length, token) in found {
            // None within another.
            if let Some(before) = text.get(from..at) {
                self.plain(before, &mut tokens)?;
                tokens.push(token);
                from = at.saturating_add(length);
            }
        }
        self.plain(text.get(from..).unwrap_or_default(), &mut tokens)?;
        Ok(tokens)
    }

    /// Adds the tokens of `text`, which has no special ones, to `tokens`.
    fn plain(&self, text: &str, tokens: &mut Vec<Token>) -> tokenizers::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let specials = self.specials.iter();
        let text = specials.fold(text.to_owned(), |text, special| {
            text.replace(&special.marked, &special.name)
        });
        let encoded = self.tokenizer.encode_fast(text, false)?;
        tokens.extend(encoded.get_ids().iter().copied().map(Token::new));
        Ok(())
    }

    /// The text of `tokens`, without special ones: with U+FFFD at its end while
    /// a character is not complete.
    pub(crate) fn decode(&self, tokens: &[Token]) -> tokenizers::Result<String> {
        let numbers: Vec<_> = tokens.iter().map(|token| token.number()).collect();
        self.tokenizer.decode(&numbers, true)
    }
}
