//! Reading commands from a request's words: the command each asks, or
//! why the words ask nothing.

use crate::command::{Answer, Catalog, Command, Control, When};
use crate::frame::Request;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Protocol;

/// The words of a request after its name.
struct Words {
    name: &'static str,
    words: std::vec::IntoIter<Vec<u8>>,
}

impl Words {
    /// The next word, which must be there.
    fn next(&mut self) -> Result<Vec<u8>, Refusal> {
        self.words.next().ok_or(Refusal::Arity(self.name))
    }

    /// The last word, which must be there and be the last.
    fn last(mut self) -> Result<Vec<u8>, Refusal> {
        let word = self.next()?;
        self.end()?;
        Ok(word)
    }

    /// Nothing more, which there must be.
    fn end(mut self) -> Result<(), Refusal> {
        match self.words.next() {
            None => Ok(()),
            Some(_) => Err(Refusal::Arity(self.name)),
        }
    }

    /// The rest of the words, at least one.
    fn rest(self) -> Result<Vec<Vec<u8>>, Refusal> {
        let rest: Vec<Vec<u8>> = self.words.collect();
        if rest.is_empty() {
            return Err(Refusal::Arity(self.name));
        }
        Ok(rest)
    }
}

/// Whether `word` is `name`, in any case.
const fn is(word: &[u8], name: &str) -> bool {
    word.eq_ignore_ascii_case(name.as_bytes())
}

/// The integer `word` spells.
fn integer(word: &[u8]) -> Result<i64, Refusal> {
    std::str::from_utf8(word)
        .ok()
        .filter(|text| !text.starts_with('+'))
        .and_then(|text| text.parse().ok())
        .ok_or(Refusal::NotInteger)
}

/// The commands, by name: the name a refusal gives, and how to read the
/// rest of the words.
type Reader = fn(Words) -> Result<Command, Refusal>;

const COMMANDS: &[(&str, Reader)] = &[
    ("ping", |mut words| {
        let message = words.words.next();
        words
            .end()
            .map(|()| Command::Control(Control::Ping(message)))
    }),
    ("echo", |words| {
        Ok(Command::Control(Control::Echo(words.last()?)))
    }),
    ("hello", hello),
    ("auth", |_| Ok(Command::Control(Control::Auth))),
    ("select", |words| {
        Ok(Command::Control(Control::Select(integer(&words.last()?)?)))
    }),
    ("quit", |_| Ok(Command::Control(Control::Quit))),
    ("reset", |words| {
        words.end().map(|()| Command::Control(Control::Reset))
    }),
    ("client", client),
    ("command", catalog),
    ("config", |mut words| {
        if is(&words.next()?, "get") {
            Ok(Command::Control(Control::ConfigGet))
        } else {
            Err(Refusal::Syntax)
        }
    }),
    ("info", |_| Ok(Command::Control(Control::Info))),
    ("get", |words| Ok(Command::Get(words.last()?))),
    ("set", set),
    ("setnx", |mut words| {
        let key = words.next()?;
        Ok(Command::SetNx(key, words.last()?))
    }),
    ("getset", |mut words| {
        let key = words.next()?;
        Ok(Command::Set {
            key,
            value: words.last()?,
            when: When::Always,
            answer: Answer::Old,
        })
    }),
    ("getdel", |words| Ok(Command::GetDel(words.last()?))),
    ("del", |words| Ok(Command::Del(words.rest()?))),
    ("unlink", |words| Ok(Command::Del(words.rest()?))),
    ("exists", |words| Ok(Command::Exists(words.rest()?))),
    ("mget", |words| Ok(Command::MGet(words.rest()?))),
    ("mset", mset),
    ("incr", |words| Ok(Command::IncrBy(words.last()?, 1))),
    ("decr", |words| Ok(Command::IncrBy(words.last()?, -1))),
    ("incrby", |mut words| {
        let key = words.next()?;
        Ok(Command::IncrBy(key, integer(&words.last()?)?))
    }),
    ("decrby", |mut words| {
        let key = words.next()?;
        let by = integer(&words.last()?)?;
        Ok(Command::IncrBy(
            key,
            by.checked_neg().ok_or(Refusal::Overflow)?,
        ))
    }),
    ("append", |mut words| {
        let key = words.next()?;
        Ok(Command::Append(key, words.last()?))
    }),
    ("strlen", |words| Ok(Command::Strlen(words.last()?))),
    ("type", |words| Ok(Command::Type(words.last()?))),
    ("scan", scan),
    ("keys", |words| {
        Ok(Command::Keys(Pattern::new(&words.last()?)))
    }),
    ("expire", |_| Err(Refusal::Unsupported("EXPIRE"))),
    ("pexpire", |_| Err(Refusal::Unsupported("PEXPIRE"))),
    ("expireat", |_| Err(Refusal::Unsupported("EXPIREAT"))),
    ("pexpireat", |_| Err(Refusal::Unsupported("PEXPIREAT"))),
    ("ttl", |_| Err(Refusal::Unsupported("TTL"))),
    ("pttl", |_| Err(Refusal::Unsupported("PTTL"))),
    ("persist", |_| Err(Refusal::Unsupported("PERSIST"))),
    ("setex", |_| Err(Refusal::Unsupported("SETEX"))),
    ("psetex", |_| Err(Refusal::Unsupported("PSETEX"))),
];

/// The command `request` asks for.
///
/// # Errors
///
/// When no command has its name, or its arguments do not fit it.
pub fn read(request: Request) -> Result<Command, Refusal> {
    let mut words = request.into_args().into_iter();
    let name = words.next().unwrap_or_default();
    let Some((known, reader)) = COMMANDS.iter().find(|(known, _)| is(&name, known)) else {
        return Err(Refusal::unknown(&name, words.as_slice()));
    };
    reader(Words { name: known, words })
}

fn hello(mut words: Words) -> Result<Command, Refusal> {
    let Some(version) = words.words.next() else {
        return Ok(Command::Control(Control::Hello {
            protocol: None,
            name: None,
        }));
    };
    let number = integer(&version).map_err(|_| Refusal::Protocol)?;
    let protocol = Protocol::numbered(number).ok_or(Refusal::Protocol)?;
    let mut name = None;
    while let Some(option) = words.words.next() {
        if is(&option, "auth") {
            let _user = words.next()?;
            let _password = words.next()?;
            return Err(Refusal::Password);
        } else if is(&option, "setname") {
            name = Some(words.next()?);
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::Control(Control::Hello {
        protocol: Some(protocol),
        name,
    }))
}

fn client(mut words: Words) -> Result<Command, Refusal> {
    let what = words.next()?;
    if is(&what, "setname") {
        Ok(Command::Control(Control::SetName(words.last()?)))
    } else if is(&what, "getname") {
        words.end().map(|()| Command::Control(Control::GetName))
    } else if is(&what, "id") {
        words.end().map(|()| Command::Control(Control::ClientId))
    } else if is(&what, "setinfo") {
        Ok(Command::Control(Control::SetInfo))
    } else {
        Err(Refusal::Syntax)
    }
}

fn catalog(mut words: Words) -> Result<Command, Refusal> {
    let Some(what) = words.words.next() else {
        return Ok(Command::Control(Control::Catalog(Catalog::List)));
    };
    if is(&what, "count") {
        Ok(Command::Control(Control::Catalog(Catalog::Count)))
    } else if is(&what, "docs") {
        Ok(Command::Control(Control::Catalog(Catalog::Docs)))
    } else {
        Err(Refusal::Syntax)
    }
}

fn set(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let value = words.next()?;
    let mut when = When::Always;
    let mut answer = Answer::Done;
    for option in words.words {
        if is(&option, "nx") && when == When::Always {
            when = When::Absent;
        } else if is(&option, "xx") && when == When::Always {
            when = When::Present;
        } else if is(&option, "get") {
            answer = Answer::Old;
        } else if ["ex", "px", "exat", "pxat", "keepttl"]
            .iter()
            .any(|expiry| is(&option, expiry))
        {
            return Err(Refusal::Unsupported("an expiry"));
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::Set {
        key,
        value,
        when,
        answer,
    })
}

fn mset(words: Words) -> Result<Command, Refusal> {
    let name = words.name;
    let mut pairs = Vec::new();
    let mut rest = words.words;
    while let Some(key) = rest.next() {
        let value = rest.next().ok_or(Refusal::Arity(name))?;
        pairs.push((key, value));
    }
    if pairs.is_empty() {
        return Err(Refusal::Arity(name));
    }
    Ok(Command::MSet(pairs))
}

fn scan(mut words: Words) -> Result<Command, Refusal> {
    let cursor = words.next()?;
    let cursor = std::str::from_utf8(&cursor)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(Refusal::Cursor)?;
    let mut pattern = None;
    let mut kind = None;
    while let Some(option) = words.words.next() {
        let value = words.words.next().ok_or(Refusal::Syntax)?;
        if is(&option, "match") {
            pattern = Some(Pattern::new(&value));
        } else if is(&option, "count") {
            // A hint: a page holds what one read of a shard gives.
            if integer(&value)? < 1 {
                return Err(Refusal::Syntax);
            }
        } else if is(&option, "type") {
            kind = Some(value);
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::Scan {
        cursor,
        pattern,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use crate::command::{Answer, Catalog, Command, Control, When};
    use crate::frame::Request;
    use crate::pattern::Pattern;
    use crate::refusal::Refusal;
    use crate::reply::Protocol;

    fn read(line: &str) -> Result<Command, Refusal> {
        let words = line
            .split(' ')
            .map(|word| word.as_bytes().to_vec())
            .collect();
        super::read(Request::new(words))
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.as_bytes().to_vec()
    }

    #[test]
    fn commands_read_in_any_case() {
        assert_eq!(read("get k"), Ok(Command::Get(bytes("k"))), "lower");
        assert_eq!(read("GeT k"), Ok(Command::Get(bytes("k"))), "mixed");
    }

    #[test]
    fn set_takes_its_options() {
        assert_eq!(
            read("SET k v nx GET"),
            Ok(Command::Set {
                key: bytes("k"),
                value: bytes("v"),
                when: When::Absent,
                answer: Answer::Old,
            }),
            "NX GET"
        );
        assert_eq!(read("SET k v NX XX"), Err(Refusal::Syntax), "both");
        assert_eq!(
            read("SET k v XX NX"),
            Err(Refusal::Syntax),
            "both, other order"
        );
        assert_eq!(
            read("SET k v EX 10"),
            Err(Refusal::Unsupported("an expiry")),
            "expiry"
        );
        assert_eq!(read("SET k"), Err(Refusal::Arity("set")), "no value");
    }

    #[test]
    fn counts_of_arguments_are_checked() {
        let cases = [
            ("GET", "get"),
            ("GET a b", "get"),
            ("DEL", "del"),
            ("MSET a", "mset"),
            ("MSET a 1 b", "mset"),
            ("PING a b", "ping"),
            ("INCR", "incr"),
            ("ECHO", "echo"),
            ("RESET x", "reset"),
        ];
        for (line, name) in cases {
            assert_eq!(read(line), Err(Refusal::Arity(name)), "{line}");
        }
    }

    #[test]
    fn numbers_are_read() {
        assert_eq!(
            read("INCRBY k -5"),
            Ok(Command::IncrBy(bytes("k"), -5)),
            "by"
        );
        assert_eq!(
            read("DECRBY k 5"),
            Ok(Command::IncrBy(bytes("k"), -5)),
            "down"
        );
        assert_eq!(
            read("DECR k"),
            Ok(Command::IncrBy(bytes("k"), -1)),
            "one down"
        );
        assert_eq!(read("INCRBY k x"), Err(Refusal::NotInteger), "not one");
        assert_eq!(read("INCRBY k +1"), Err(Refusal::NotInteger), "plus");
        assert_eq!(
            read("DECRBY k -9223372036854775808"),
            Err(Refusal::Overflow),
            "the least"
        );
    }

    #[test]
    fn hello_names_a_version() {
        assert_eq!(
            read("HELLO 3 SETNAME me"),
            Ok(Command::Control(Control::Hello {
                protocol: Some(Protocol::Resp3),
                name: Some(bytes("me")),
            })),
            "3"
        );
        assert_eq!(read("HELLO 4"), Err(Refusal::Protocol), "4");
        assert_eq!(read("HELLO x"), Err(Refusal::Protocol), "x");
        assert_eq!(read("HELLO 3 AUTH a b"), Err(Refusal::Password), "auth");
        assert_eq!(read("HELLO 3 WHAT"), Err(Refusal::Syntax), "what");
    }

    #[test]
    fn scan_takes_its_options() {
        assert_eq!(
            read("SCAN 7 MATCH a* COUNT 100 TYPE string"),
            Ok(Command::Scan {
                cursor: 7,
                pattern: Some(Pattern::new(b"a*")),
                kind: Some(bytes("string")),
            }),
            "all"
        );
        assert_eq!(read("SCAN x"), Err(Refusal::Cursor), "cursor");
        assert_eq!(read("SCAN 0 COUNT 0"), Err(Refusal::Syntax), "count");
        let least = Command::Scan {
            cursor: 0,
            pattern: None,
            kind: None,
        };
        assert_eq!(read("SCAN 0 COUNT 1"), Ok(least), "the least count");
        assert_eq!(read("SCAN 0 MATCH"), Err(Refusal::Syntax), "no pattern");
    }

    #[test]
    fn the_rest_reads() {
        let cases = [
            ("PING", Command::Control(Control::Ping(None))),
            (
                "PING hi",
                Command::Control(Control::Ping(Some(bytes("hi")))),
            ),
            ("SELECT 0", Command::Control(Control::Select(0))),
            (
                "CLIENT SETNAME n",
                Command::Control(Control::SetName(bytes("n"))),
            ),
            ("CLIENT GETNAME", Command::Control(Control::GetName)),
            ("CLIENT ID", Command::Control(Control::ClientId)),
            (
                "CLIENT SETINFO LIB-NAME x",
                Command::Control(Control::SetInfo),
            ),
            ("COMMAND", Command::Control(Control::Catalog(Catalog::List))),
            (
                "COMMAND DOCS",
                Command::Control(Control::Catalog(Catalog::Docs)),
            ),
            (
                "COMMAND COUNT",
                Command::Control(Control::Catalog(Catalog::Count)),
            ),
            ("CONFIG GET save", Command::Control(Control::ConfigGet)),
            ("INFO server", Command::Control(Control::Info)),
            ("SETNX k v", Command::SetNx(bytes("k"), bytes("v"))),
            ("GETDEL k", Command::GetDel(bytes("k"))),
            ("UNLINK a b", Command::Del(vec![bytes("a"), bytes("b")])),
            ("EXISTS a a", Command::Exists(vec![bytes("a"), bytes("a")])),
            ("MGET a", Command::MGet(vec![bytes("a")])),
            ("MSET a 1", Command::MSet(vec![(bytes("a"), bytes("1"))])),
            ("APPEND k v", Command::Append(bytes("k"), bytes("v"))),
            ("STRLEN k", Command::Strlen(bytes("k"))),
            ("TYPE k", Command::Type(bytes("k"))),
            ("KEYS *", Command::Keys(Pattern::new(b"*"))),
        ];
        for (line, command) in cases {
            assert_eq!(read(line), Ok(command), "{line}");
        }
    }

    #[test]
    fn unknown_commands_and_expiries_are_refused() {
        assert!(
            matches!(read("FROB a"), Err(Refusal::Unknown { .. })),
            "unknown"
        );
        assert_eq!(read(""), Err(Refusal::unknown(b"", &[])), "nameless");
        assert_eq!(
            read("EXPIRE k 1"),
            Err(Refusal::Unsupported("EXPIRE")),
            "expire"
        );
        assert_eq!(read("CLIENT FROB"), Err(Refusal::Syntax), "client");
        assert_eq!(read("CONFIG SET a b"), Err(Refusal::Syntax), "config");
    }
}
