//! Reading the commands about Lua scripts.

use oleaph_storage::Digest;

use super::{Words, integer, is};
use crate::command::{Command, Eval};
use crate::refusal::Refusal;

/// `EVAL script numkeys [key ...] [arg ...]`.
pub(super) fn eval(mut words: Words) -> Result<Command, Refusal> {
    let body = words.next()?;
    let (keys, args) = keyed(words)?;
    Ok(Command::Eval(Eval::Body { body, keys, args }))
}

/// `EVALSHA sha1 numkeys [key ...] [arg ...]`.
pub(super) fn eval_sha(mut words: Words) -> Result<Command, Refusal> {
    let digest = digest(&words.next()?);
    let (keys, args) = keyed(words)?;
    Ok(Command::Eval(Eval::Digest { digest, keys, args }))
}

/// `SCRIPT LOAD script`, `SCRIPT EXISTS sha1 ...` and `SCRIPT FLUSH
/// [ASYNC | SYNC]`.
pub(super) fn script(mut words: Words) -> Result<Command, Refusal> {
    let asked = words.next()?;
    let eval = if is(&asked, "load") {
        Eval::Load(words.last()?)
    } else if is(&asked, "exists") {
        Eval::Exists(
            words
                .rest()?
                .iter()
                .map(Vec::as_slice)
                .map(digest)
                .collect(),
        )
    } else if is(&asked, "flush") {
        match words.words.next() {
            Some(how) if !is(&how, "async") && !is(&how, "sync") => return Err(Refusal::Syntax),
            _ => words.end()?,
        }
        Eval::Flush
    } else {
        return Err(Refusal::Syntax);
    };
    Ok(Command::Eval(eval))
}

/// The names of the keys a script touches, and its arguments.
type Keyed = (Vec<Vec<u8>>, Vec<Vec<u8>>);

/// The keys and the arguments after a count of keys.
fn keyed(mut words: Words) -> Result<Keyed, Refusal> {
    let count = usize::try_from(integer(&words.next()?)?)
        .map_err(|_| Refusal::Negative("Number of keys"))?;
    let mut keys = Vec::with_capacity(count.min(words.words.len()));
    for _ in 0..count {
        keys.push(words.words.next().ok_or(Refusal::KeysPastArgs)?);
    }
    Ok((keys, words.words.collect()))
}

/// The digest forty hexadecimal digits spell, in either case.
fn digest(word: &[u8]) -> Option<Digest> {
    let mut bytes = [0_u8; 20];
    if word.len() != 40 {
        return None;
    }
    for (byte, pair) in bytes.iter_mut().zip(word.chunks_exact(2)) {
        let text = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(text, 16).ok()?;
    }
    Some(Digest::new(bytes))
}
