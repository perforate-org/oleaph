//! Reading commands from a request's words: the command each asks, or
//! why the words ask nothing.

use std::time::Duration;

use oleaph_storage::Deadline;

mod channel;
mod hash;
mod list;
mod script;
mod set;
mod sorted;

use self::sorted::By;
use crate::command::{
    Access, Added, Answer, Asked, Bounds, Caching, Catalog, Combine, Command, Control, Credentials,
    Ends, Hash, List, Listened, Lives, Many, Multi, Order, Renew, Side, Sorted, Told, Tracked,
    Unsorted, When, Whole,
};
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

/// What an expiry counts in.
#[derive(Debug, Clone, Copy)]
enum Unit {
    Seconds,
    Millis,
}

/// What an expiry counts from.
#[derive(Debug, Clone, Copy)]
enum Counted {
    /// The moment the command runs at.
    After,
    /// The Unix epoch.
    At,
}

/// The expiry options `SET` and `GETEX` take: the word, what it counts
/// in and from.
const EXPIRIES: [(&str, Unit, Counted); 4] = [
    ("ex", Unit::Seconds, Counted::After),
    ("px", Unit::Millis, Counted::After),
    ("exat", Unit::Seconds, Counted::At),
    ("pxat", Unit::Millis, Counted::At),
];

/// The expiry option `word` names, if it names one.
fn expiry_named(word: &[u8]) -> Option<(Unit, Counted)> {
    EXPIRIES
        .iter()
        .find(|(name, _, _)| is(word, name))
        .map(|&(_, unit, counted)| (unit, counted))
}

/// The milliseconds `word` counts in `unit`, as `name` reads them.
fn millis(name: &'static str, word: &[u8], unit: Unit) -> Result<i64, Refusal> {
    let count = integer(word)?;
    match unit {
        Unit::Seconds => count.checked_mul(1000).ok_or(Refusal::Expiry(name)),
        Unit::Millis => Ok(count),
    }
}

/// When a value ends `millis` counted from `counted`, a positive span.
const fn ending(counted: Counted, millis: u64) -> Ends {
    match counted {
        Counted::After => Ends::After(Duration::from_millis(millis)),
        Counted::At => Ends::At(Deadline::from_millis(millis)),
    }
}

/// The end an expiry of `SET`, `SETEX` or `GETEX` gives: it must be
/// positive.
fn expiry(
    name: &'static str,
    word: &[u8],
    (unit, counted): (Unit, Counted),
) -> Result<Ends, Refusal> {
    let millis = u64::try_from(millis(name, word, unit)?)
        .ok()
        .filter(|millis| *millis > 0)
        .ok_or(Refusal::Expiry(name))?;
    Ok(ending(counted, millis))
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
    ("auth", auth),
    ("select", |words| {
        Ok(Command::Control(Control::Select(integer(&words.last()?)?)))
    }),
    ("quit", |_| Ok(Command::Control(Control::Quit))),
    ("reset", |words| {
        words.end().map(|()| Command::Control(Control::Reset))
    }),
    ("time", |words| {
        words.end().map(|()| Command::Control(Control::Time))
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
    ("cluster", cluster),
    ("readonly", |words| {
        words.end().map(|()| Command::Control(Control::Routing))
    }),
    ("readwrite", |words| {
        words.end().map(|()| Command::Control(Control::Routing))
    }),
    ("asking", |words| {
        words.end().map(|()| Command::Control(Control::Routing))
    }),
    ("multi", |words| {
        words.end().map(|()| Command::Multi(Multi::Begin))
    }),
    ("exec", |words| {
        words.end().map(|()| Command::Multi(Multi::Exec))
    }),
    ("discard", |words| {
        words.end().map(|()| Command::Multi(Multi::Discard))
    }),
    ("watch", |words| {
        Ok(Command::Multi(Multi::Watch(words.rest()?)))
    }),
    ("unwatch", |words| {
        words.end().map(|()| Command::Multi(Multi::Unwatch))
    }),
    ("subscribe", |words| {
        channel::subscribe(words, Listened::Channel)
    }),
    ("psubscribe", |words| {
        channel::subscribe(words, Listened::Pattern)
    }),
    ("unsubscribe", |words| {
        Ok(channel::unsubscribe(words, Listened::Channel))
    }),
    ("punsubscribe", |words| {
        Ok(channel::unsubscribe(words, Listened::Pattern))
    }),
    ("publish", channel::publish),
    ("eval", |words| script::eval(words, Access::Write)),
    ("eval_ro", |words| script::eval(words, Access::Read)),
    ("evalsha", |words| script::eval_sha(words, Access::Write)),
    ("evalsha_ro", |words| script::eval_sha(words, Access::Read)),
    ("script", script::script),
    ("fcall", |words| script::fcall(words, Access::Write)),
    ("fcall_ro", |words| script::fcall(words, Access::Read)),
    ("function", script::function),
    ("pubsub", channel::pubsub),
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
            lives: Lives::Ending(Ends::Never),
        })
    }),
    ("setex", |words| set_for(words, Unit::Seconds)),
    ("psetex", |words| set_for(words, Unit::Millis)),
    ("getex", get_ex),
    ("getdel", |words| Ok(Command::GetDel(words.last()?))),
    ("del", |words| Ok(Command::Del(words.rest()?))),
    ("unlink", |words| Ok(Command::Del(words.rest()?))),
    ("exists", |words| Ok(Command::Exists(words.rest()?))),
    ("mget", |words| Ok(Command::MGet(words.rest()?))),
    ("mset", mset),
    ("incr", |words| incr_by(words, Some(1))),
    ("decr", |words| incr_by(words, Some(-1))),
    ("incrby", |words| incr_by(words, None)),
    ("decrby", |words| {
        let Command::IncrBy { key, by, within } = incr_by(words, None)? else {
            return Err(Refusal::Syntax);
        };
        let by = by.checked_neg().ok_or(Refusal::Overflow)?;
        Ok(Command::IncrBy { key, by, within })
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
    ("expire", |words| {
        expire(words, (Unit::Seconds, Counted::After))
    }),
    ("pexpire", |words| {
        expire(words, (Unit::Millis, Counted::After))
    }),
    ("expireat", |words| {
        expire(words, (Unit::Seconds, Counted::At))
    }),
    ("pexpireat", |words| {
        expire(words, (Unit::Millis, Counted::At))
    }),
    ("persist", |words| {
        Ok(Command::Expire {
            key: words.last()?,
            ends: Ends::Never,
            when: Renew::Expiring,
        })
    }),
    ("ttl", |words| {
        Ok(Command::Lifetime(words.last()?, Told::SecondsLeft))
    }),
    ("pttl", |words| {
        Ok(Command::Lifetime(words.last()?, Told::MillisLeft))
    }),
    ("expiretime", |words| {
        Ok(Command::Lifetime(words.last()?, Told::SecondsAt))
    }),
    ("pexpiretime", |words| {
        Ok(Command::Lifetime(words.last()?, Told::MillisAt))
    }),
    ("hset", |words| hash::set(words, Added::Count)),
    ("hmset", |words| hash::set(words, Added::Done)),
    ("hsetnx", hash::set_nx),
    ("hget", hash::get),
    ("hmget", hash::mget),
    ("hexists", hash::exists),
    ("hstrlen", hash::strlen),
    ("hlen", |words| Ok(Command::Hash(Hash::Len(words.last()?)))),
    ("hdel", hash::del),
    ("hincrby", hash::incr_by),
    ("hgetall", |words| hash::all(words, Whole::Pairs)),
    ("hkeys", |words| hash::all(words, Whole::Fields)),
    ("hvals", |words| hash::all(words, Whole::Values)),
    ("zadd", sorted::add),
    ("zincrby", sorted::incr_by),
    ("zrem", sorted::rem),
    ("zscore", |words| sorted::scores(words, Many::One)),
    ("zmscore", |words| sorted::scores(words, Many::Many)),
    ("zcard", |words| {
        Ok(Command::Sorted(Sorted::Card(words.last()?)))
    }),
    ("zcount", sorted::count),
    ("zrank", |words| sorted::rank(words, Order::Ascending)),
    ("zrevrank", |words| sorted::rank(words, Order::Descending)),
    ("zrange", |words| sorted::range(words, None)),
    ("zrevrange", |words| {
        sorted::range(words, Some((By::Rank, Order::Descending)))
    }),
    ("zrangebyscore", |words| {
        sorted::range(words, Some((By::Score, Order::Ascending)))
    }),
    ("zrevrangebyscore", |words| {
        sorted::range(words, Some((By::Score, Order::Descending)))
    }),
    ("sadd", set::add),
    ("srem", set::rem),
    ("sismember", |words| set::has(words, Many::One)),
    ("smismember", |words| set::has(words, Many::Many)),
    ("scard", |words| {
        Ok(Command::Unsorted(Unsorted::Card(words.last()?)))
    }),
    ("smembers", set::members),
    ("sscan", set::scan),
    ("sinter", |words| set::combined(words, Combine::Inter)),
    ("sunion", |words| set::combined(words, Combine::Union)),
    ("sdiff", |words| set::combined(words, Combine::Diff)),
    ("sintercard", set::inter_card),
    ("spop", set::pop),
    ("smove", set::moved),
    ("sinterstore", |words| set::store(words, Combine::Inter)),
    ("sunionstore", |words| set::store(words, Combine::Union)),
    ("sdiffstore", |words| set::store(words, Combine::Diff)),
    ("srandmember", set::sample),
    ("lpush", |words| {
        list::push(words, Side::Front, When::Always)
    }),
    ("rpush", |words| list::push(words, Side::Back, When::Always)),
    ("lpushx", |words| {
        list::push(words, Side::Front, When::Present)
    }),
    ("rpushx", |words| {
        list::push(words, Side::Back, When::Present)
    }),
    ("lpop", |words| list::pop(words, Side::Front)),
    ("rpop", |words| list::pop(words, Side::Back)),
    ("llen", |words| Ok(Command::List(List::Len(words.last()?)))),
    ("lindex", list::index),
    ("lrange", list::range),
    ("lset", list::set),
    ("linsert", list::insert),
    ("lrem", list::rem),
    ("ltrim", list::trim),
    ("lmove", list::moved),
    ("rpoplpush", list::pop_push),
    ("lpos", list::pos),
    ("blpop", |words| list::blocking_pop(words, Side::Front)),
    ("brpop", |words| list::blocking_pop(words, Side::Back)),
    ("blmove", |words| list::blocking_move(words, None)),
    ("brpoplpush", |words| {
        list::blocking_move(words, Some((Side::Back, Side::Front)))
    }),
];

/// The command `request` asks for.
///
/// # Errors
///
/// When no command has its name, or its arguments do not fit it.
pub fn read(request: Request) -> Result<Command, Refusal> {
    named(request).1
}

/// The same, with the name of the command, if there is one of that name.
pub(crate) fn named(request: Request) -> (Option<&'static str>, Result<Command, Refusal>) {
    let mut words = request.into_args().into_iter();
    let name = words.next().unwrap_or_default();
    match COMMANDS.iter().find(|(known, _)| is(&name, known)) {
        Some((known, reader)) => (Some(known), reader(Words { name: known, words })),
        None => (None, Err(Refusal::unknown(&name, words.as_slice()))),
    }
}

fn hello(mut words: Words) -> Result<Command, Refusal> {
    let Some(version) = words.words.next() else {
        return Ok(Command::Control(Control::Hello {
            protocol: None,
            name: None,
            credentials: None,
        }));
    };
    let number = integer(&version).map_err(|_| Refusal::Protocol)?;
    let protocol = Protocol::numbered(number).ok_or(Refusal::Protocol)?;
    let (mut name, mut credentials) = (None, None);
    while let Some(option) = words.words.next() {
        if is(&option, "auth") {
            credentials = Some(Credentials {
                user: Some(words.next()?),
                password: words.next()?.into(),
            });
        } else if is(&option, "setname") {
            name = Some(words.next()?);
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::Control(Control::Hello {
        protocol: Some(protocol),
        name,
        credentials,
    }))
}

fn auth(mut words: Words) -> Result<Command, Refusal> {
    let first = words.next()?;
    let (user, password) = match words.words.next() {
        None => (None, first),
        Some(password) => (Some(first), password),
    };
    words.end()?;
    let password = password.into();
    Ok(Command::Control(Control::Auth(Credentials {
        user,
        password,
    })))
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
    } else if is(&what, "tracking") {
        tracking(words).map(|tracked| Command::Control(Control::Tracking(tracked)))
    } else if is(&what, "caching") {
        let said = words.last()?;
        let caching = [("yes", Caching::Yes), ("no", Caching::No)];
        let caching = caching.into_iter().find(|(word, _)| is(&said, word));
        let (_, caching) = caching.ok_or(Refusal::Syntax)?;
        Ok(Command::Control(Control::Caching(caching)))
    } else if is(&what, "trackinginfo") {
        words
            .end()
            .map(|()| Command::Control(Control::TrackingInfo))
    } else if is(&what, "getredir") {
        words.end().map(|()| Command::Control(Control::Redirected))
    } else {
        Err(Refusal::Syntax)
    }
}

/// What `CLIENT TRACKING` asks for: nothing, when it is `OFF`.
fn tracking(mut words: Words) -> Result<Option<Tracked>, Refusal> {
    let switch = words.next()?;
    let mut tracked = Tracked::Every;
    for option in words.words {
        let asked = if is(&option, "optin") {
            Tracked::Chosen
        } else if is(&option, "optout") {
            Tracked::Others
        } else if ["bcast", "prefix", "noloop", "redirect"]
            .iter()
            .any(|word| is(&option, word))
        {
            return Err(Refusal::TracksPlainly);
        } else {
            return Err(Refusal::Syntax);
        };
        if tracked != Tracked::Every && tracked != asked {
            return Err(Refusal::Exclusive("OPTIN and OPTOUT"));
        }
        tracked = asked;
    }
    if is(&switch, "on") {
        Ok(Some(tracked))
    } else if is(&switch, "off") {
        Ok(None)
    } else {
        Err(Refusal::Syntax)
    }
}

/// The questions `CLUSTER` takes with no argument, by name.
const ASKED: &[(&str, Asked)] = &[
    ("slots", Asked::Slots),
    ("shards", Asked::Shards),
    ("nodes", Asked::Nodes),
    ("info", Asked::Info),
    ("myid", Asked::MyId),
];

fn cluster(mut words: Words) -> Result<Command, Refusal> {
    let what = words.next()?;
    let asked = if is(&what, "keyslot") {
        Asked::KeySlot(words.last()?)
    } else {
        let (_, asked) = ASKED
            .iter()
            .find(|(name, _)| is(&what, name))
            .ok_or(Refusal::Syntax)?;
        words.end()?;
        asked.clone()
    };
    Ok(Command::Control(Control::Cluster(asked)))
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
    let mut lives = None;
    while let Some(option) = words.words.next() {
        if is(&option, "nx") && when == When::Always {
            when = When::Absent;
        } else if is(&option, "xx") && when == When::Always {
            when = When::Present;
        } else if is(&option, "get") {
            answer = Answer::Old;
        } else if is(&option, "keepttl") && lives.is_none() {
            lives = Some(Lives::AsBefore);
        } else if let Some(named) = expiry_named(&option).filter(|_| lives.is_none()) {
            let word = words.words.next().ok_or(Refusal::Syntax)?;
            lives = Some(Lives::Ending(expiry("set", &word, named)?));
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::Set {
        key,
        value,
        when,
        answer,
        lives: lives.unwrap_or(Lives::Ending(Ends::Never)),
    })
}

/// `SETEX key seconds value` and `PSETEX key millis value`.
fn set_for(mut words: Words, unit: Unit) -> Result<Command, Refusal> {
    let name = words.name;
    let key = words.next()?;
    let span = words.next()?;
    let value = words.last()?;
    Ok(Command::Set {
        key,
        value,
        when: When::Always,
        answer: Answer::Done,
        lives: Lives::Ending(expiry(name, &span, (unit, Counted::After))?),
    })
}

/// `INCRBY key by [MIN n] [MAX n]`, or `INCR key [MIN n] [MAX n]` when
/// `by` is given: the bounds are Oleaph DB's own.
fn incr_by(mut words: Words, by: Option<i64>) -> Result<Command, Refusal> {
    let key = words.next()?;
    let by = match by {
        Some(by) => by,
        None => integer(&words.next()?)?,
    };
    let within = bounds(words)?;
    Ok(Command::IncrBy { key, by, within })
}

/// `[MIN n] [MAX n]`, each at most once, and nothing after: the bounds
/// of an add.
fn bounds(mut words: Words) -> Result<Bounds, Refusal> {
    let (mut least, mut most) = (None, None);
    while let Some(option) = words.words.next() {
        let end = if is(&option, "min") {
            &mut least
        } else if is(&option, "max") {
            &mut most
        } else {
            return Err(Refusal::Syntax);
        };
        let word = words.words.next().ok_or(Refusal::Syntax)?;
        if end.replace(integer(&word)?).is_some() {
            return Err(Refusal::Syntax);
        }
    }
    Bounds::new(least.unwrap_or(i64::MIN), most.unwrap_or(i64::MAX)).ok_or(Refusal::Syntax)
}

/// `GETEX key [EX s | PX ms | EXAT s | PXAT ms | PERSIST]`.
fn get_ex(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let Some(option) = words.words.next() else {
        return Ok(Command::GetEx(key, None));
    };
    let ends = if is(&option, "persist") {
        Ends::Never
    } else {
        let named = expiry_named(&option).ok_or(Refusal::Syntax)?;
        let word = words.words.next().ok_or(Refusal::Syntax)?;
        expiry("getex", &word, named)?
    };
    match words.words.next() {
        None => Ok(Command::GetEx(key, Some(ends))),
        Some(_) => Err(Refusal::Syntax),
    }
}

/// `EXPIRE key span [NX | XX | GT | LT]` and its kin: a span at or
/// before the moment removes the key.
fn expire(mut words: Words, (unit, counted): (Unit, Counted)) -> Result<Command, Refusal> {
    let name = words.name;
    let key = words.next()?;
    let millis = millis(name, &words.next()?, unit)?;
    // A span not past the moment ends the key at once: no moment comes
    // before the clock's start.
    let ends = u64::try_from(millis)
        .ok()
        .filter(|millis| *millis > 0)
        .map_or(Ends::At(Deadline::ZERO), |millis| ending(counted, millis));
    let mut flags = Flags::default();
    for option in words.words {
        flags.add(&option)?;
    }
    Ok(Command::Expire {
        key,
        ends,
        when: flags.renew()?,
    })
}

/// A flag of an `EXPIRE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Nx,
    Xx,
    Gt,
    Lt,
}

/// The flags, by name.
const FLAGS: [(&str, Flag); 4] = [
    ("nx", Flag::Nx),
    ("xx", Flag::Xx),
    ("gt", Flag::Gt),
    ("lt", Flag::Lt),
];

/// The flags of an `EXPIRE`, as they are given.
#[derive(Debug, Default)]
struct Flags(Vec<Flag>);

impl Flags {
    /// Notes the flag `word` names.
    fn add(&mut self, word: &[u8]) -> Result<(), Refusal> {
        let (_, flag) = FLAGS
            .iter()
            .find(|(name, _)| is(word, name))
            .ok_or(Refusal::Syntax)?;
        self.0.push(*flag);
        Ok(())
    }

    /// When the flags renew a lifetime: `NX` with any other, or `GT` with
    /// `LT`, do not go together.
    fn renew(&self) -> Result<Renew, Refusal> {
        let has = |flag: Flag| self.0.contains(&flag);
        Ok(
            match (has(Flag::Nx), has(Flag::Xx), has(Flag::Gt), has(Flag::Lt)) {
                (false, false, false, false) => Renew::Always,
                (true, false, false, false) => Renew::Lasting,
                (false, true, false, false) => Renew::Expiring,
                // A lasting key lives longer than any deadline: GT renews
                // only a key that expires.
                (false, _, true, false) => Renew::Later,
                (false, false, false, true) => Renew::Sooner,
                (false, true, false, true) => Renew::ExpiringSooner,
                (true, _, _, _) => return Err(Refusal::Exclusive("NX and XX, GT or LT")),
                (false, _, true, true) => return Err(Refusal::Exclusive("GT and LT")),
            },
        )
    }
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
    use std::collections::BTreeSet;
    use std::time::Duration;

    use oleaph_storage::Deadline;
    use oleaph_support_pages::{Page, Row, Works};

    use crate::command::{
        Answer, Bounds, Catalog, Command, Control, Credentials, Ends, Lives, Renew, Told, When,
    };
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
    fn the_page_of_redis_tells_what_works() {
        let page = Page::read(include_str!("../../../../../docs/support/redis.md"));
        let commands = |works| {
            let rows = page.rows().iter();
            let rows = rows.filter(move |row| row.section() == "Commands" && row.works() == works);
            let names = rows.flat_map(Row::examples);
            names
                .map(|name| name.to_lowercase())
                .collect::<BTreeSet<_>>()
        };
        let read_here = super::COMMANDS.iter().map(|(name, _)| (*name).to_owned());
        assert_eq!(commands(Works::Yes), read_here.collect(), "each of them");
        for name in commands(Works::No) {
            let refused = matches!(read(&name), Err(Refusal::Unknown { .. }));
            assert!(refused, "{name}");
        }
        let options = page.rows().iter().filter(|row| row.section() == "Options");
        for row in options {
            for example in row.examples() {
                let read = read(example);
                assert_eq!(
                    read.is_ok(),
                    row.works() == Works::Yes,
                    "{example}: {read:?}"
                );
            }
        }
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
                lives: Lives::Ending(Ends::Never),
            }),
            "NX GET"
        );
        assert_eq!(read("SET k v NX XX"), Err(Refusal::Syntax), "both");
        assert_eq!(
            read("SET k v XX NX"),
            Err(Refusal::Syntax),
            "both, other order"
        );
        assert_eq!(read("SET k"), Err(Refusal::Arity("set")), "no value");
    }

    /// The lifetime a `SET` with `options` gives.
    fn lives(options: &str) -> Result<Option<Lives>, Refusal> {
        let Command::Set { lives, .. } = read(&format!("SET k v {options}"))? else {
            return Ok(None);
        };
        Ok(Some(lives))
    }

    #[test]
    fn set_takes_an_expiry() {
        let cases = [
            ("EX 10", Lives::Ending(Ends::After(Duration::from_secs(10)))),
            (
                "PX 10",
                Lives::Ending(Ends::After(Duration::from_millis(10))),
            ),
            (
                "EXAT 10",
                Lives::Ending(Ends::At(Deadline::from_millis(10_000))),
            ),
            (
                "pxat 10",
                Lives::Ending(Ends::At(Deadline::from_millis(10))),
            ),
            ("KEEPTTL", Lives::AsBefore),
            ("NX KEEPTTL GET", Lives::AsBefore),
        ];
        for (options, expected) in cases {
            assert_eq!(lives(options), Ok(Some(expected)), "{options}");
        }
        let refused = [
            ("EX 0", Refusal::Expiry("set")),
            ("PX -1", Refusal::Expiry("set")),
            ("EX 9223372036854775807", Refusal::Expiry("set")),
            ("EX x", Refusal::NotInteger),
            ("EX", Refusal::Syntax),
            ("EX 1 PX 1", Refusal::Syntax),
            ("EX 1 KEEPTTL", Refusal::Syntax),
            ("KEEPTTL KEEPTTL", Refusal::Syntax),
        ];
        for (options, refusal) in refused {
            assert_eq!(lives(options), Err(refusal), "{options}");
        }
    }

    #[test]
    fn setex_and_getex_read() {
        let set = |lives| Command::Set {
            key: bytes("k"),
            value: bytes("v"),
            when: When::Always,
            answer: Answer::Done,
            lives,
        };
        assert_eq!(
            read("SETEX k 2 v"),
            Ok(set(Lives::Ending(Ends::After(Duration::from_secs(2))))),
            "setex"
        );
        assert_eq!(
            read("PSETEX k 2 v"),
            Ok(set(Lives::Ending(Ends::After(Duration::from_millis(2))))),
            "psetex"
        );
        assert_eq!(read("SETEX k 0 v"), Err(Refusal::Expiry("setex")), "zero");
        assert_eq!(
            read("PSETEX k -1 v"),
            Err(Refusal::Expiry("psetex")),
            "less"
        );
        assert_eq!(read("SETEX k 1"), Err(Refusal::Arity("setex")), "no value");
        let cases = [
            ("GETEX k", None),
            ("GETEX k PERSIST", Some(Ends::Never)),
            ("GETEX k EX 3", Some(Ends::After(Duration::from_secs(3)))),
            ("GETEX k PXAT 3", Some(Ends::At(Deadline::from_millis(3)))),
        ];
        for (line, ends) in cases {
            assert_eq!(read(line), Ok(Command::GetEx(bytes("k"), ends)), "{line}");
        }
        assert_eq!(read("GETEX k EX 0"), Err(Refusal::Expiry("getex")), "zero");
        assert_eq!(read("GETEX k EX"), Err(Refusal::Syntax), "no span");
        assert_eq!(read("GETEX k FROB"), Err(Refusal::Syntax), "frob");
        assert_eq!(read("GETEX k PERSIST EX 1"), Err(Refusal::Syntax), "two");
    }

    #[test]
    fn expire_takes_its_flags() {
        let expire = |ends, when| Command::Expire {
            key: bytes("k"),
            ends,
            when,
        };
        let cases = [
            (
                "EXPIRE k 2",
                expire(Ends::After(Duration::from_secs(2)), Renew::Always),
            ),
            (
                "PEXPIRE k 2 nx",
                expire(Ends::After(Duration::from_millis(2)), Renew::Lasting),
            ),
            (
                "EXPIREAT k 2 XX",
                expire(Ends::At(Deadline::from_millis(2000)), Renew::Expiring),
            ),
            (
                "PEXPIREAT k 2 GT",
                expire(Ends::At(Deadline::from_millis(2)), Renew::Later),
            ),
            (
                "EXPIRE k 2 XX GT",
                expire(Ends::After(Duration::from_secs(2)), Renew::Later),
            ),
            (
                "EXPIRE k 2 LT",
                expire(Ends::After(Duration::from_secs(2)), Renew::Sooner),
            ),
            (
                "EXPIRE k 2 LT XX",
                expire(Ends::After(Duration::from_secs(2)), Renew::ExpiringSooner),
            ),
            (
                "EXPIRE k 0",
                expire(Ends::At(Deadline::ZERO), Renew::Always),
            ),
            (
                "PEXPIRE k -5",
                expire(Ends::At(Deadline::ZERO), Renew::Always),
            ),
            ("PERSIST k", expire(Ends::Never, Renew::Expiring)),
        ];
        for (line, command) in cases {
            assert_eq!(read(line), Ok(command), "{line}");
        }
        let refused = [
            (
                "EXPIRE k 1 NX XX",
                Refusal::Exclusive("NX and XX, GT or LT"),
            ),
            (
                "EXPIRE k 1 GT NX",
                Refusal::Exclusive("NX and XX, GT or LT"),
            ),
            ("EXPIRE k 1 GT LT", Refusal::Exclusive("GT and LT")),
            ("EXPIRE k 1 FROB", Refusal::Syntax),
            ("EXPIRE k x", Refusal::NotInteger),
            ("EXPIRE k 9223372036854775807", Refusal::Expiry("expire")),
            ("EXPIRE k", Refusal::Arity("expire")),
            ("PERSIST k j", Refusal::Arity("persist")),
        ];
        for (line, refusal) in refused {
            assert_eq!(read(line), Err(refusal), "{line}");
        }
    }

    #[test]
    fn lifetimes_are_told() {
        let cases = [
            ("TTL k", Told::SecondsLeft),
            ("PTTL k", Told::MillisLeft),
            ("EXPIRETIME k", Told::SecondsAt),
            ("PEXPIRETIME k", Told::MillisAt),
        ];
        for (line, told) in cases {
            assert_eq!(
                read(line),
                Ok(Command::Lifetime(bytes("k"), told)),
                "{line}"
            );
        }
        assert_eq!(read("TTL"), Err(Refusal::Arity("ttl")), "no key");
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
            ("TIME x", "time"),
        ];
        for (line, name) in cases {
            assert_eq!(read(line), Err(Refusal::Arity(name)), "{line}");
        }
    }

    #[test]
    fn numbers_are_read() {
        let added = |by, least, most| {
            Ok(Command::IncrBy {
                key: bytes("k"),
                by,
                within: Bounds::new(least, most).unwrap(),
            })
        };
        let (any, all) = (i64::MIN, i64::MAX);
        assert_eq!(read("INCRBY k -5"), added(-5, any, all), "by");
        assert_eq!(read("DECRBY k 5"), added(-5, any, all), "down");
        assert_eq!(read("DECR k"), added(-1, any, all), "one down");
        assert_eq!(read("DECRBY k 10 MIN 0"), added(-10, 0, all), "spends");
        assert_eq!(read("INCR k max 9 min -1"), added(1, -1, 9), "both");
        assert_eq!(read("INCR k MIN 2 MIN 3"), Err(Refusal::Syntax), "twice");
        assert_eq!(read("INCR k MIN 2 MAX 1"), Err(Refusal::Syntax), "empty");
        assert_eq!(read("INCR k MIN"), Err(Refusal::Syntax), "no end");
        assert_eq!(read("INCR k LOW 0"), Err(Refusal::Syntax), "unknown");
        assert_eq!(read("INCR k MIN x"), Err(Refusal::NotInteger), "not one");
        assert_eq!(read("INCRBY k x"), Err(Refusal::NotInteger), "not one");
        assert_eq!(read("INCRBY k +1"), Err(Refusal::NotInteger), "plus");
        assert_eq!(
            read("DECRBY k -9223372036854775808"),
            Err(Refusal::Overflow),
            "the least"
        );
    }

    fn shown(user: Option<&str>, password: &str) -> Credentials {
        Credentials {
            user: user.map(bytes),
            password: bytes(password).into(),
        }
    }

    #[test]
    fn auth_takes_a_password_and_whose_it_is() {
        for (line, credentials) in [
            ("AUTH b", shown(None, "b")),
            ("AUTH a b", shown(Some("a"), "b")),
        ] {
            let auth = Command::Control(Control::Auth(credentials));
            assert_eq!(read(line), Ok(auth), "{line}");
        }
        for line in ["AUTH", "AUTH a b c"] {
            assert_eq!(read(line), Err(Refusal::Arity("auth")), "{line}");
        }
    }

    #[test]
    fn hello_names_a_version() {
        assert_eq!(
            read("HELLO 3 SETNAME me"),
            Ok(Command::Control(Control::Hello {
                protocol: Some(Protocol::Resp3),
                name: Some(bytes("me")),
                credentials: None,
            })),
            "3"
        );
        assert_eq!(read("HELLO 4"), Err(Refusal::Protocol), "4");
        assert_eq!(read("HELLO x"), Err(Refusal::Protocol), "x");
        assert_eq!(
            read("HELLO 2 AUTH a b SETNAME me"),
            Ok(Command::Control(Control::Hello {
                protocol: Some(Protocol::Resp2),
                name: Some(bytes("me")),
                credentials: Some(shown(Some("a"), "b")),
            })),
            "auth"
        );
        assert_eq!(read("HELLO 3 AUTH a"), Err(Refusal::Arity("hello")));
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
    fn unknown_commands_are_refused() {
        assert!(
            matches!(read("FROB a"), Err(Refusal::Unknown { .. })),
            "unknown"
        );
        assert_eq!(read(""), Err(Refusal::unknown(b"", &[])), "nameless");
        assert_eq!(read("CLIENT FROB"), Err(Refusal::Syntax), "client");
        assert_eq!(read("CONFIG SET a b"), Err(Refusal::Syntax), "config");
    }
}
