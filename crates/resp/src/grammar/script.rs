//! Reading the commands about Lua scripts.

use oleaph_storage::Digest;

use super::{Words, integer, is};
use crate::command::{Access, Command, Eval, Function, Kept, Listed};
use crate::pattern::Pattern;
use crate::refusal::Refusal;

/// `EVAL script numkeys [key ...] [arg ...]`, and `EVAL_RO` as `access`
/// says.
pub(super) fn eval(mut words: Words, access: Access) -> Result<Command, Refusal> {
    let body = words.next()?;
    let (keys, args) = keyed(words)?;
    Ok(Command::Eval(Eval::Body {
        body,
        keys,
        args,
        access,
    }))
}

/// `EVALSHA sha1 numkeys [key ...] [arg ...]`, and `EVALSHA_RO` as
/// `access` says.
pub(super) fn eval_sha(mut words: Words, access: Access) -> Result<Command, Refusal> {
    let digest = digest(&words.next()?);
    let (keys, args) = keyed(words)?;
    Ok(Command::Eval(Eval::Digest {
        digest,
        keys,
        args,
        access,
    }))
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
        flushed(words)?;
        Eval::Flush
    } else {
        return Err(Refusal::Syntax);
    };
    Ok(Command::Eval(eval))
}

/// `FCALL function numkeys [key ...] [arg ...]`, and `FCALL_RO` as
/// `access` says.
pub(super) fn fcall(mut words: Words, access: Access) -> Result<Command, Refusal> {
    let name = words.next()?;
    let (keys, args) = keyed(words)?;
    Ok(Command::Eval(Eval::Function(Function::Call {
        name,
        keys,
        args,
        access,
    })))
}

/// `FUNCTION LOAD [REPLACE] code`, `FUNCTION DELETE library`, `FUNCTION
/// LIST [LIBRARYNAME pattern] [WITHCODE]` and `FUNCTION FLUSH [ASYNC |
/// SYNC]`.
pub(super) fn function(mut words: Words) -> Result<Command, Refusal> {
    let asked = words.next()?;
    let function = if is(&asked, "load") {
        let first = words.next()?;
        if is(&first, "replace") {
            Function::Load {
                code: words.last()?,
                kept: Kept::Replaced,
            }
        } else {
            words.end()?;
            Function::Load {
                code: first,
                kept: Kept::Stays,
            }
        }
    } else if is(&asked, "delete") {
        Function::Delete(words.last()?)
    } else if is(&asked, "list") {
        let mut matching = None;
        let mut code = Listed::Bare;
        while let Some(word) = words.words.next() {
            if is(&word, "withcode") && code == Listed::Bare {
                code = Listed::WithCode;
            } else if is(&word, "libraryname") && matching.is_none() {
                matching = Some(Pattern::new(&words.next()?));
            } else {
                return Err(Refusal::Syntax);
            }
        }
        Function::List { matching, code }
    } else if is(&asked, "flush") {
        flushed(words)?;
        Function::Flush
    } else {
        return Err(Refusal::Syntax);
    };
    Ok(Command::Eval(Eval::Function(function)))
}

/// The rest of a `FLUSH`: nothing, `ASYNC` or `SYNC`.
fn flushed(mut words: Words) -> Result<(), Refusal> {
    match words.words.next() {
        Some(how) if !is(&how, "async") && !is(&how, "sync") => Err(Refusal::Syntax),
        _ => words.end(),
    }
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
