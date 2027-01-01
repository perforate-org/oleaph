//! Procedures the tests of `oleaph-wasm` call, one for each thing a
//! procedure may do or try, written with `oleaph-procedure`.

use std::ops::Bound;
use std::time::Duration;

use oleaph_procedure::{
    Answer, Bucket, Cache, Caches, Call, Caller, Card, Cell, Direction, EdgeLabel, Error, Failed, Fault, Fired,
    GraphMut, Journal, Kind, Map, Message, Method, Migrations, NodeId, NodeLabel, Procedures,
    Property, Queue, Raw, Refusal, Reply, Request, RequestLimit, Returned, Scope, Set, Setup,
    Shared, SubGraph, Timer, Upload, Volume, Voucher, When, Word, WordId, log,
};

struct Guest;

/// Every key as it is: a key under the first prefix the call declares is
/// that prefix and then the rest.
fn raw() -> Map<Raw, Vec<u8>> {
    Map::whole()
}

/// The graph's labels and properties, by what their values are.
const PLAYER: NodeLabel = NodeLabel::new(0);
const RETIRED: NodeLabel = NodeLabel::new(1);
const FRIEND: EdgeLabel = EdgeLabel::new(0);
const RATED: EdgeLabel<f32> = EdgeLabel::new(1);
const LEVEL: Property<u32> = Property::new(0);

/// Every key as it is, holding a counter.
fn counters() -> Map<Raw, i64> {
    Map::whole()
}

/// The stamina of each player: a map a client reads as `oleaph-sdk` lays
/// it out.
fn stamina() -> Map<String, i64> {
    Map::named("stamina")
}

/// The stamina that a player has left, which a node keeps.
const LEFT: Cache<String, i64> = Cache::named("left", |query, player| {
    Ok(query.get(&stamina(), player)?.unwrap_or(0))
});

/// What no result may be: the time.
const LATE: Cache<(), i64> = Cache::named("late", |query, ()| Ok(query.now() as i64));

/// How long each player waits, once in seconds and now in milliseconds.
fn waits() -> Map<String, u64> {
    Map::<String, u32>::named("waits").change(
        2,
        |seconds| u64::from(seconds) * 1000,
        |ms| (ms / 1000) as u32,
    )
}

/// What each order is of, which `ordered` has the other way round since the
/// change 3.
fn orders() -> Map<u64, String> {
    Map::named("orders").revisit(3)
}

/// What was said in the last minute: louder since the change 2.
fn said_lately() -> Journal<String> {
    let said = Journal::<String>::named("said").max_age(Duration::from_secs(60));
    said.change(2, |quiet| quiet + "!", |loud| loud.trim_end_matches('!').to_owned())
}

/// Bytes, each of which is one more since the change 4: of an app of its own,
/// as one whose volume changed cannot write what it read before.
#[cfg(feature = "dump")]
fn dump() -> Volume {
    Volume::named("dump").rewrite(4, |update, dump| {
        let mut page = [0; 4096];
        for at in 0..dump.size(update)? {
            let at = u64::from(at) * 4096;
            dump.read(update, at, &mut page)?;
            page.iter_mut().for_each(|byte| *byte = byte.wrapping_add(1));
            dump.write(update, at, &page)?;
        }
        Ok(())
    })
}

/// The orders, by what they are of.
fn ordered() -> Map<(String, u64), u8> {
    Map::named("ordered")
}

/// Where the keys under `prefix` end: just before the least key past
/// them, or past every key when `prefix` is empty or all `0xFF`.
fn past(prefix: &[u8]) -> Bound<Raw> {
    let mut past = prefix.to_vec();
    while let Some(last) = past.pop() {
        if let Some(raised) = last.checked_add(1) {
            past.push(raised);
            return Bound::Excluded(Raw::new(past));
        }
    }
    Bound::Unbounded
}

/// What a refusal or a malformed value replies: the procedure goes on.
fn said(error: Error) -> Vec<u8> {
    let why = match error {
        Error::Refused(Refusal::Undeclared) => "undeclared",
        Error::Refused(Refusal::ReadOnly) => "read-only",
        Error::Refused(Refusal::NotAnInteger) => "not an integer",
        Error::Refused(Refusal::Overflow) => "overflow",
        Error::Refused(Refusal::Misnamed) => "misnamed",
        Error::Refused(Refusal::TooLarge) => "too large",
        Error::Refused(Refusal::Missing) => "missing",
        Error::Refused(Refusal::Full) => "full",
        Error::Refused(Refusal::Mistyped) => "mistyped",
        Error::Refused(Refusal::Unkept) => "unkept",
        Error::Refused(Refusal::Reserved) => "reserved",
        Error::Refused(Refusal::Crowded) => "crowded",
        Error::Refused(Refusal::Declined) => "declined",
        Error::OutOfBounds => "out of bounds",
        Error::Cycle => "a cycle",
        Error::Refused(_) | Error::Malformed(_) | _ => "malformed",
    };
    format!("refused: {why}").into_bytes()
}

/// `Ok` of what `result` came to, or of what its error says.
/// A fault, as the reply that tells it.
fn faulted(fault: Fault) -> Result<Vec<u8>, Failed> {
    Ok(format!("fault: {fault:?}").into_bytes())
}

fn replied(result: Result<Vec<u8>, Error>) -> Result<Vec<u8>, Failed> {
    Ok(result.unwrap_or_else(said))
}

/// The integer the argument at `index` writes in decimal, or `or`.
fn integer(call: &Call, index: usize, or: i64) -> i64 {
    call.text(index)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(or)
}

/// The 32 bytes of the argument at `index`.
fn number(call: &Call, index: usize) -> Result<[u8; 32], Failed> {
    let bytes = call.arg(index)?.try_into();
    bytes.map_err(|_| Failed::with("not 32 bytes"))
}

/// The node an argument names, `partition:number`, as nodes print.
fn node(call: &Call, index: usize) -> Result<NodeId, Failed> {
    let text = call.text(index)?;
    let (partition, number) = text
        .split_once(':')
        .ok_or_else(|| Failed::with("no node"))?;
    let parsed = partition.parse().ok().zip(number.parse().ok());
    let (partition, number) = parsed.ok_or_else(|| Failed::with("no node"))?;
    Ok(NodeId::new(partition, number))
}

impl Procedures for Guest {
    fn catalog() -> Vec<Card> {
        vec![
            Card::query("left", "How much stamina a player has left.")
                .reads(&stamina())
                .takes("player", Kind::Text, "the player's name")
                .answers(&["stamina"]),
            Card::update("stamina", "Spends a player's stamina when enough is left.")
                .reads(&stamina())
                .takes("player", Kind::Text, "the player's name")
                .may_take("cost", Kind::Integer, "how much to spend")
                .takes("note", Kind::Text, "why, which a call may leave out too")
                .answers(&["stamina"]),
        ]
    }

    /// Keeps the config it is given, but one that it does not take.
    fn setup() -> Option<Setup> {
        Some(Setup::new(|update, config| {
            if config.is_empty() {
                return Ok(());
            }
            let _was = update.put(&raw(), &Raw::new("config"), &config.to_vec())?;
            if config == b"none" {
                return Err(Failed::with("no such config"));
            }
            Ok(())
        }))
    }

    fn limits() -> Vec<RequestLimit> {
        let minute = Duration::from_secs(60);
        vec![RequestLimit::per_address("/hammered", 1, minute)]
    }

    fn caches() -> Caches {
        Caches::new().of(&LEFT).of(&LATE)
    }

    fn migrations() -> Migrations {
        let changes = Migrations::new();
        #[cfg(feature = "dump")]
        let changes = changes.of(&dump());
        changes
            .of(&waits())
            .of(&said_lately())
            .each(3, &orders(), |update, order| {
                if order.value().is_empty() {
                    return Err(Failed::with("an order of nothing"));
                }
                update.put(&ordered(), &(order.value().clone(), *order.key()), &1)?;
                Ok(())
            })
            // How many players wait, once for the space.
            .once(4, |update| {
                let some = update.range(&waits(), &.., 10)?.len();
                update.put(&raw(), &Raw::new("waited"), &some.to_string().into_bytes())?;
                Ok(())
            })
    }

    fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
        let prefix = call.prefixes().first().cloned().unwrap_or_default();
        let at = |rest: &[u8]| Raw::new([prefix.as_slice(), rest].concat());
        let first = call.args().first().cloned().unwrap_or_default();
        match call.name() {
            // Its arguments, joined.
            "echo" => Ok(call.args().concat()),
            // Calls itself as deep as the first argument says, then sets the
            // prefix's key.
            "deep" => {
                let depth = u64::try_from(integer(&call, 0, 0)).unwrap_or_default();
                let reached = deep(depth).to_string().into_bytes();
                let mut update = call.update();
                replied(update.put(&raw(), &at(b""), &reached).map(|_| reached))
            }
            // Sets the prefix's key to the first argument, and reads it back.
            "set-get" => {
                let mut update = call.update();
                replied((|| {
                    update.put(&raw(), &at(b""), &first)?;
                    Ok(update.get(&raw(), &at(b""))?.unwrap_or_default())
                })())
            }
            // Adds the first argument to the prefix's counter, or to the
            // key the second names.
            "add" => {
                let by = integer(&call, 0, 1);
                let rest = call.args().get(1).cloned().unwrap_or_else(|| b"n".to_vec());
                let mut update = call.update();
                replied(
                    update
                        .add(&counters(), &at(&rest), by)
                        .map(|sum| sum.to_string().into_bytes()),
                )
            }
            // The stamina check of a game: spends the first argument from
            // the prefix's counter when enough is left, else replies -1.
            "spend" => {
                let cost = integer(&call, 0, 0);
                let mut update = call.update();
                replied((|| {
                    let left = update
                        .get(&counters(), &at(b"n"))
                        .unwrap_or(None)
                        .unwrap_or(0);
                    if left < cost {
                        return Ok(b"-1".to_vec());
                    }
                    Ok(update
                        .add(&counters(), &at(b"n"), -cost)?
                        .to_string()
                        .into_bytes())
                })())
            }
            // The stamina the player the first argument names has left.
            "left" => {
                let player = call.text(0)?;
                let left = call.query().get(&stamina(), &player)?.unwrap_or(0);
                Ok(left.to_string().into_bytes())
            }
            // The same, as it is kept: before the player spends what the second
            // argument says, if it says any, and after.
            "left-kept" => {
                let (player, cost) = (call.text(0)?, integer(&call, 1, 0));
                let mut update = call.update();
                let before = LEFT.get(&update, &player)?;
                if cost != 0 {
                    let _left = update.add(&stamina(), &player, -cost)?;
                }
                let after = LEFT.get(&update, &player)?;
                Ok(format!("{before} {after}").into_bytes())
            }
            // The time, as it is not kept.
            "late" => Ok(LATE.get(&call.query(), &())?.to_string().into_bytes()),
            // The same on a typed map: the player is the first argument,
            // the cost the second.
            "stamina" => {
                let player = call.text(0)?;
                let cost = integer(&call, 1, 0);
                let mut update = call.update();
                let left = update.get(&stamina(), &player)?.unwrap_or(0);
                if left < cost {
                    return Err(Failed::with("not enough stamina"));
                }
                Ok(update
                    .add(&stamina(), &player, -cost)?
                    .to_string()
                    .into_bytes())
            }
            // Doubles how long the player the first argument names waits: how
            // long that was before, and is.
            "wait-twice" => {
                let player = call.text(0)?;
                let mut update = call.update();
                let was = update.get(&waits(), &player)?.unwrap_or(1000);
                let put = update
                    .put(&waits(), &player, &(was * 2))?
                    .unwrap_or_default();
                let is = update
                    .range(&waits(), &.., 1)?
                    .pop()
                    .map(|(_, is)| is)
                    .unwrap_or_default();
                Ok(format!("{put} {is}").into_bytes())
            }
            // Says what the arguments are.
            "utter" => {
                let said = call.args().iter();
                let said: Vec<_> = said.map(|said| String::from_utf8_lossy(said).into_owned()).collect();
                let _numbers = said_lately().extend(&mut call.update(), &said)?;
                Ok(Vec::new())
            }
            // What was said lately.
            "heard" => Ok(format!("{:?}", said_lately().range(&call.query(), &.., 99)?).into_bytes()),
            // The first and the last byte of the dump.
            #[cfg(feature = "dump")]
            "dumped" => {
                let query = call.query();
                let mut bytes = [0; 2];
                if let Some(last) = (u64::from(dump().size(&query)?) * 4096).checked_sub(1) {
                    dump().read(&query, 0, &mut bytes[..1])?;
                    dump().read(&query, last, &mut bytes[1..])?;
                }
                Ok(format!("{bytes:?}").into_bytes())
            }
            // Adds to a map whose values changed, which is not done.
            "wait-more" => {
                let waits =
                    Map::<String, i64>::named("waits").change(2, |seconds| seconds, |ms| *ms);
                let player = call.text(0)?;
                replied(
                    call.update()
                        .add(&waits, &player, 1)
                        .map(|sum| sum.to_string().into_bytes()),
                )
            }
            // Sets the prefix's key to the first argument for as many
            // milliseconds as the second says, or users/1 outside the app's
            // area when the call names no prefix: the value it held.
            "lend" => {
                let lent = Duration::from_millis(integer(&call, 1, 0).unsigned_abs());
                let named = !call.prefixes().is_empty();
                let mut update = call.update();
                let held = if named {
                    update.put_expiring(&raw(), &at(b""), &first, lent)
                } else {
                    update.put_expiring(&Shared::of(&raw()), &Raw::new("users/1"), &first, lent)
                };
                replied(held.map(Option::unwrap_or_default))
            }
            // Takes the prefix's key, and says what it held.
            "take" => {
                let mut update = call.update();
                replied(
                    update
                        .remove(&raw(), &at(b""))
                        .map(Option::unwrap_or_default),
                )
            }
            // Writes three keys under the prefix, then lists the first two.
            "entries" => {
                let mut update = call.update();
                replied((|| {
                    for rest in [&b"a"[..], b"b", b"c"] {
                        update.put(&raw(), &at(rest), &rest.to_vec())?;
                    }
                    let listed =
                        update.range(&raw(), &(Bound::Included(at(b"")), past(&prefix)), 2)?;
                    Ok(listed
                        .into_iter()
                        .flat_map(|(key, value)| [key.into_bytes(), value])
                        .flatten()
                        .collect())
                })())
            }
            // Lists the last two keys under the prefix, once it wrote each of its
            // arguments there.
            "entries-back" => {
                let wrote = call.args().to_vec();
                let mut update = call.update();
                replied((|| {
                    for rest in &wrote {
                        update.put(&raw(), &at(rest), rest)?;
                    }
                    let listed =
                        update.range_back(&raw(), &(Bound::Included(at(b"")), past(&prefix)), 2)?;
                    Ok(listed
                        .into_iter()
                        .flat_map(|(key, value)| [key.into_bytes(), value])
                        .flatten()
                        .collect())
                })())
            }
            // Does to the set of who likes the first argument what the second
            // says, with the third: what it came to, and who likes it then.
            "likes" => {
                let (likes, who) = (
                    Set::<String>::named("likes").of(&call.text(0)?),
                    call.text(2)?,
                );
                let does = call.text(1)?;
                let mut update = call.update();
                replied((|| {
                    let came = match does.as_str() {
                        "insert" => likes.insert(&mut update, &who)?,
                        "remove" => likes.remove(&mut update, &who)?,
                        _ => likes.contains(&update, &who)?,
                    };
                    let first = likes.range(&update, &.., 2)?.join(",");
                    let last = likes.range_back(&update, &.., 2)?.join(",");
                    Ok(format!("{came} {first} {last}").into_bytes())
                })())
            }
            // What the views of the page the first argument names come to, set
            // to the second for as many milliseconds as the third says, or
            // added to, or taken.
            "views" => {
                let views = Cell::<i64>::named("views").of(&call.text(0)?);
                let (to, lent) = (integer(&call, 1, -1), integer(&call, 2, 0));
                let mut update = call.update();
                replied((|| {
                    let came = match (to, lent) {
                        (-1, _) => views.get(&update)?,
                        (0, _) => views.take(&mut update)?,
                        (to, -1) => views.set(&mut update, &to)?,
                        (by, 0) => Some(views.add(&mut update, by)?),
                        (to, lent) => views.set_expiring(
                            &mut update,
                            &to,
                            Duration::from_millis(lent.unsigned_abs()),
                        )?,
                    };
                    Ok(format!("{came:?}").into_bytes())
                })())
            }
            // Writes the second argument into a volume from the byte the
            // first says, once it has two pages, and reads as many bytes from
            // the one the third says; fails after that when a fourth is given.
            "volume" => {
                let volume = Volume::named("volume");
                let bytes = call.text(1)?;
                let [to, from] = [0, 2].map(|index| integer(&call, index, 0).unsigned_abs());
                let fails = call.arg(3).is_ok();
                let mut update = call.update();
                let read = replied((|| {
                    if volume.size(&update)? == 0 {
                        volume.grow(&mut update, 2)?;
                    }
                    volume.write(&mut update, to, bytes.as_bytes())?;
                    let mut read = vec![0; bytes.len()];
                    volume.read(&update, from, &mut read)?;
                    Ok(read)
                })());
                if fails {
                    Err(Failed::with("it is to fail"))
                } else {
                    read
                }
            }
            // Adds what follows the first argument to a journal that keeps its
            // last four and to a queue, and takes as many from the queue as
            // that says: the journal, what was taken and how many are left.
            "records" => {
                let (journal, queue) =
                    (Journal::named("journal").max_len(4), Queue::named("queue"));
                let limit = u32::try_from(integer(&call, 0, 0)).unwrap_or(0);
                let said = call
                    .args()
                    .iter()
                    .skip(1)
                    .map(|arg| String::from_utf8_lossy(arg).into_owned())
                    .collect::<Vec<_>>();
                let mut update = call.update();
                replied((|| {
                    let numbers = journal.extend(&mut update, &said)?;
                    queue.extend(&mut update, &said)?;
                    let taken = queue.pop_many(&mut update, limit)?;
                    let kept = journal.range(&update, &.., 9)?;
                    Ok(
                        format!("{numbers:?} {kept:?} {taken:?} {}", queue.len(&update)?)
                            .into_bytes(),
                    )
                })())
            }
            // Puts its arguments in a map of a scope and takes the first and
            // the last out, then the first two of those left: what it took.
            "ends" => {
                let line = Scope::named("line").map::<String, ()>("ends");
                let said = call
                    .args()
                    .iter()
                    .map(|arg| String::from_utf8_lossy(arg).into_owned())
                    .collect::<Vec<_>>();
                let mut update = call.update();
                replied((|| {
                    for each in &said {
                        update.put(&line, each, &())?;
                    }
                    let seen = (update.first(&line)?, update.last(&line)?);
                    let popped = (update.pop_first(&line)?, update.pop_last(&line)?);
                    let same = seen == popped;
                    let removed = update.remove_range(&line, &.., 2)?;
                    let left = update.range(&line, &.., 8)?.len();
                    let (first, last) = popped;
                    let name = |entry: Option<(String, ())>| {
                        entry.map_or_else(|| "none".to_owned(), |(name, ())| name)
                    };
                    Ok(
                        format!("{} {} {same} {removed} {left}", name(first), name(last))
                            .into_bytes(),
                    )
                })())
            }
            // Puts what the second argument packs, for as long as the third
            // says, and gets what the fourth does: in the app's area, or
            // outside it as the first says. Then lists the keys back.
            "packed" => {
                use oleaph_procedure::__bindings::oleaph::db::{keys, shared};
                let lent = call.value::<u64>(2).ok();
                let (put, get) = (call.arg(1)?, call.arg(3)?);
                let answered = if call.arg(0)? == b"shared" {
                    shared::put_packed(put, lent).and_then(|()| {
                        let order = keys::Order::Ascending;
                        let listed = shared::entries_packed(b"users/", Some(b"users0"), 8, order)?;
                        Ok([shared::get_packed(get)?, listed].concat())
                    })
                } else {
                    keys::put_packed(put, lent).and_then(|()| {
                        let order = keys::Order::Descending;
                        Ok([
                            keys::get_packed(get)?,
                            keys::entries_packed(b"", None, 2, order)?,
                        ]
                        .concat())
                    })
                };
                Ok(answered.unwrap_or_else(|refusal| refusal.name().into()))
            }
            // Removes what users/ holds outside the app's area.
            "clear-users" => {
                let mut update = call.update();
                replied(
                    update
                        .remove_range(
                            &Shared::of(&raw()),
                            &(Raw::new("users/")..Raw::new("users0")),
                            8,
                        )
                        .map(|removed| removed.to_string().into_bytes()),
                )
            }
            // Writes, then fails: none of its writes apply.
            "write-then-fail" => {
                call.update().put(&raw(), &at(b""), &b"lost".to_vec())?;
                Err(Failed::with("failed on purpose"))
            }
            // Reads a key under no prefix it declares.
            "stray" => replied(
                call.query()
                    .get(&raw(), &Raw::new("elsewhere"))
                    .map(|_| Vec::new()),
            ),
            // Moves users/1 to users/2, outside the app's area, counts
            // users/n up by 2, and answers what it moved, every value under
            // users/, and the last of them.
            "share" => {
                let (users, tallies) = (raw(), counters());
                let (shared, tallied) = (Shared::of(&users), Shared::of(&tallies));
                let mut update = call.update();
                replied((|| {
                    let copied = update
                        .get(&shared, &Raw::new("users/1"))?
                        .unwrap_or_default();
                    update.put(&shared, &Raw::new("users/2"), &copied)?;
                    let moved = update
                        .remove(&shared, &Raw::new("users/1"))?
                        .unwrap_or_default();
                    update.add(&tallied, &Raw::new("users/n"), 2)?;
                    let listed =
                        update.range(&shared, &(Raw::new("users/")..Raw::new("users0")), 8)?;
                    let last =
                        update.range_back(&shared, &(Raw::new("users/")..Raw::new("users0")), 1)?;
                    let found = listed.into_iter().chain(last).flat_map(|(_, value)| value);
                    Ok(moved.into_iter().chain(found).collect())
                })())
            }
            // Makes the bucket the first argument names.
            "bucket" => {
                let bucket = Bucket::named(call.text(0)?);
                bucket
                    .create(&mut call.update())
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // Puts the third argument, as text, at the key the second names
            // in the bucket the first names, where no object is: its tag.
            "attach" => {
                let (bucket, key, body) = (
                    Bucket::named(call.text(0)?),
                    call.text(1)?,
                    call.arg(2)?.to_vec(),
                );
                let upload = Upload::of(body).typed("text/plain").noting("By", "guest");
                let put = bucket.put(&mut call.update(), &key, &upload, When::Absent);
                put.map(|object| object.etag().as_bytes().to_vec())
                    .or_else(faulted)
            }
            // The body of the object at the key the second argument names in
            // the bucket the first names, its type, size and metadata.
            "attached" => {
                let (bucket, key) = (Bucket::named(call.text(0)?), call.text(1)?);
                let query = call.query();
                (|| {
                    let object = bucket.head(&query, &key)?;
                    let body = bucket.read(&query, &key)?;
                    let noted: Vec<String> = object
                        .metadata()
                        .iter()
                        .map(|(name, value)| format!("{name}={value}"))
                        .collect();
                    Ok([
                        body,
                        format!(
                            " {} {} {}",
                            object.content_type(),
                            object.size(),
                            noted.join(",")
                        )
                        .into_bytes(),
                    ]
                    .concat())
                })()
                .or_else(faulted)
            }
            // Deletes the object at the key the second argument names in the
            // bucket the first names.
            "detach" => {
                let (bucket, key) = (Bucket::named(call.text(0)?), call.text(1)?);
                bucket
                    .delete(&mut call.update(), &key)
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // The keys of the bucket the first argument names, after the one
            // the second names.
            "attachments" => {
                let (bucket, after) = (Bucket::named(call.text(0)?), call.text(1)?);
                let listed = bucket.list(&call.query(), "", &after, 1000);
                listed
                    .map(|listed| {
                        listed
                            .into_iter()
                            .map(|(key, _)| key)
                            .collect::<Vec<_>>()
                            .join(",")
                            .into_bytes()
                    })
                    .or_else(faulted)
            }
            // Vouches, in the bucket the first argument names, by the id the
            // second holds, to read the keys under the third until 10 s
            // from now, for the caller when it signed and for the bearer
            // otherwise.
            "vouch" => {
                let (bucket, id, prefix) = (
                    Bucket::named(call.text(0)?),
                    call.arg(1)?.to_vec(),
                    call.text(2)?,
                );
                let mut update = call.update();
                let voucher = Voucher::reading(prefix, update.now().saturating_add(10_000));
                let voucher = match update.caller() {
                    Caller::Principal(principal) => voucher.held_by(&principal),
                    _ => voucher,
                };
                bucket
                    .vouch(&mut update, &id, &voucher)
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // Revokes, in the bucket the first argument names, the voucher
            // whose id the second holds.
            "revoke" => {
                let (bucket, id) = (Bucket::named(call.text(0)?), call.arg(1)?.to_vec());
                bucket
                    .revoke(&mut call.update(), &id)
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // Opens, in the bucket the first argument names, the object
            // at the key the second names to anyone for 10 s from now.
            "open" => {
                let (bucket, key) = (Bucket::named(call.text(0)?), call.text(1)?);
                let mut update = call.update();
                let until = update.now().saturating_add(10_000);
                bucket
                    .open(&mut update, &key, until)
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // Closes, in the bucket the first argument names, the object at
            // the key the second names.
            "close" => {
                let (bucket, key) = (Bucket::named(call.text(0)?), call.text(1)?);
                bucket
                    .close(&mut call.update(), &key)
                    .map(|()| Vec::new())
                    .or_else(faulted)
            }
            // Gives the word that the key the third argument holds speaks for
            // the person the second holds to the space the first names,
            // until as many milliseconds from now as the fourth says: its id.
            "give" => {
                let lasts = call.text(3)?.parse().unwrap_or(0);
                let until = call.query().now().saturating_add(lasts);
                let word = Word {
                    audience: call.text(0)?,
                    person: number(&call, 1)?,
                    key: call.arg(2)?.to_vec(),
                    until: Duration::from_millis(until),
                };
                match word.give(&mut call.update()) {
                    Ok(id) => Ok(id.as_bytes().to_vec()),
                    Err(refused) => Ok(format!("{refused:?}").into_bytes()),
                }
            }
            // Takes back the word whose id the first argument holds.
            "withdraw" => {
                let id = WordId::new(number(&call, 0)?);
                let stood = id.withdraw(&mut call.update());
                Ok(format!("{stood:?}").into_bytes())
            }
            // The shard's clock.
            "now" => Ok(call.query().now().to_string().into_bytes()),
            // Who made the call.
            "caller" => Ok(match call.query().caller() {
                Caller::Anonymous => b"anonymous".to_vec(),
                Caller::Principal(principal) => {
                    [b"principal ".as_slice(), principal.as_bytes()].concat()
                }
                Caller::Daemon(name) => [b"daemon ".as_slice(), name.as_bytes()].concat(),
                Caller::Shard => b"shard".to_vec(),
                _ => b"other".to_vec(),
            }),
            // A NaN made at run time, as its bits.
            "nan" => {
                let zero = core::hint::black_box(0.0_f64);
                Ok((zero / zero).to_bits().to_be_bytes().to_vec())
            }
            // Asks for a GET of the first argument, whose answer goes to
            // `fetched` with the call's prefixes and the context `ctx`.
            "fetch" => {
                let url = call.text(0)?;
                let request = Request::new(Method::Get, &url, 1024, "fetched")
                    .header("accept", b"text/plain")
                    .prefixes(call.prefixes().to_vec())
                    .context(b"ctx".to_vec());
                let mut update = call.update();
                replied(update.call_out(request).map(|()| b"asked".to_vec()))
            }
            // Posts the third argument to the path that the second names of
            // the program of the daemon that the first does; the answer goes
            // to `fetched` with the call's prefixes and the context `ctx`. With
            // a fourth it waits for so many milliseconds.
            "mail" => {
                let request = Request::new(Method::Post, &call.text(1)?, 1024, "fetched")
                    .header("x-by", b"app")
                    .body(call.arg(2)?.to_vec())
                    .prefixes(call.prefixes().to_vec())
                    .context(b"ctx".to_vec());
                let daemon = call.text(0)?;
                let within = call.text(3).ok().and_then(|text| text.parse().ok());
                let within = within.map(core::time::Duration::from_millis);
                let mut update = call.update();
                replied(
                    update
                        .call_daemon(&daemon, request, within)
                        .map(|()| b"asked".to_vec()),
                )
            }
            // Sends the procedure named by the second argument of the app
            // named by the first, on the call's prefixes, the rest of the
            // arguments; its reply goes to `told` with the context `ctx`.
            "tell" => {
                let (app, procedure) = (call.text(0)?, call.text(1)?);
                let message = Message::new(&app, &procedure, "told")
                    .keys(call.prefixes().to_vec())
                    .args(call.args().get(2..).unwrap_or_default().to_vec())
                    .prefixes(call.prefixes().to_vec())
                    .context(b"ctx".to_vec());
                let mut update = call.update();
                replied(update.send_message(message).map(|()| b"sent".to_vec()))
            }
            // Takes a reply: writes it, or why there was none, to the
            // prefix's key.
            "told" => {
                let reply = Reply::of(call.args())?;
                let said = match reply.replied {
                    Ok(Returned::Replied(bytes)) => [reply.context, b" ok ", bytes].concat(),
                    Ok(Returned::Failed(bytes)) => [reply.context, b" failed ", bytes].concat(),
                    Ok(_) => [reply.context, b" other"].concat(),
                    Err(unanswered) => {
                        [reply.context, b" ", format!("{unanswered:?}").as_bytes()].concat()
                    }
                };
                let mut update = call.update();
                replied(update.put(&raw(), &at(b""), &said).map(|_| said.clone()))
            }
            // Publishes the second argument on the channel the first
            // names, as text and as bytes, then fails if there is a third.
            "publish" => {
                let (channel, said) = (call.text(0)?, call.text(1)?);
                let fails = call.args().len() > 2;
                let mut update = call.update();
                let published = update
                    .publish(&channel, said.as_str())
                    .and_then(|()| update.publish(&channel, said.into_bytes()));
                if fails {
                    return Err(Failed::with("published in vain"));
                }
                replied(published.map(|()| b"published".to_vec()))
            }
            // Sets a timer for the moment the first argument gives, whose
            // firing goes to `rang` with the call's prefixes and the
            // context `ctx`.
            "ring" => {
                let at = call.value::<u64>(0)?;
                let timer = Timer::new(at, "rang")
                    .prefixes(call.prefixes().to_vec())
                    .context(b"ctx".to_vec());
                let mut update = call.update();
                replied(update.schedule(timer).map(|()| b"set".to_vec()))
            }
            // Takes a timer's firing: writes its context to each prefix's
            // key.
            "rang" => {
                let fired = Fired::of(call.args())?;
                let said = [fired.context, b" rang"].concat();
                let prefixes = call.prefixes().to_vec();
                let mut update = call.update();
                let put = prefixes.into_iter().try_for_each(|prefix| {
                    update.put(&raw(), &Raw::new(prefix), &said).map(|_| ())
                });
                replied(put.map(|()| said.clone()))
            }
            // Takes an answer: writes the status and the body, or why there
            // was none, to the prefix's key.
            "fetched" => {
                let answer = Answer::of(call.args())?;
                let said = match &answer.fetched {
                    Ok(response) => [
                        answer.context,
                        b" ",
                        response.status.to_string().as_bytes(),
                        b" ",
                        response.body,
                    ]
                    .concat(),
                    Err(unanswered) => {
                        [answer.context, b" ", format!("{unanswered:?}").as_bytes()].concat()
                    }
                };
                let mut update = call.update();
                replied(update.put(&raw(), &at(b""), &said).map(|_| said.clone()))
            }
            // Adds two players who are friends and rate each other, at levels
            // 1 and 2, and reads it all back: the two nodes, then what it
            // read.
            "befriend" => {
                let mut update = call.update();
                let mut graph = update.graph();
                replied((|| {
                    let a = graph.add_node_with_labels(&[PLAYER])?;
                    let b = graph.add_node_near(&[a], &[PLAYER])?;
                    graph.add_edge(a, b, FRIEND)?;
                    graph.add_edge_with_value(a, b, RATED, 4.5)?;
                    graph.add_edge_with_value(b, a, RATED, 2.0)?;
                    graph.set_property(a, LEVEL, 1)?;
                    graph.set_property(b, LEVEL, 2)?;
                    let read = (
                        graph.neighbors(a, FRIEND)? == [b],
                        graph.neighbors_directed(b, FRIEND, Direction::Incoming)? == [a],
                        graph.contains_edge(b, a, FRIEND)?,
                        graph.degree(a, RATED, Direction::Outgoing)?,
                        graph.edge_value(a, b, RATED)?,
                        graph.edges_directed(a, RATED, Direction::Incoming)? == [(b, 2.0)],
                        graph.property(b, LEVEL)?,
                        graph.has_node_label(a, PLAYER)?,
                    );
                    Ok(format!("{a} {b} {read:?}").into_bytes())
                })())
            }
            // Undoes to the players the arguments name what `befriend` did,
            // one thing at a time, and then removes the first.
            "part" => {
                let (a, b) = (node(&call, 0)?, node(&call, 1)?);
                let mut update = call.update();
                let mut graph = update.graph();
                replied((|| {
                    let done = (
                        graph.remove_edge(a, b, FRIEND)?,
                        graph.remove_edge(a, b, FRIEND)?,
                        graph.remove_property(a, LEVEL)?,
                        graph.property(a, LEVEL)?,
                        graph.add_node_label(b, RETIRED)?,
                        graph.add_node_label(b, RETIRED)?,
                        graph.remove_node_label(b, PLAYER)?,
                        graph.node_labels(b)? == [RETIRED],
                    );
                    graph.remove_node(a)?;
                    let left = graph.degree(b, RATED, Direction::Incoming)?;
                    Ok(format!("{done:?} {left}").into_bytes())
                })())
            }
            // The level of the player the first argument names.
            "level" => {
                let player = node(&call, 0)?;
                replied(
                    call.query()
                        .graph()
                        .property(player, LEVEL)
                        .map(|level| format!("{level:?}").into_bytes()),
                )
            }
            // How many friends the player the first argument names has, by
            // their count and by listing them.
            "friends" => {
                let player = node(&call, 0)?;
                let query = call.query();
                let counted = query.graph().degree(player, FRIEND, Direction::Outgoing)?;
                let listed = query.graph().neighbors(player, FRIEND);
                let listed =
                    listed.map_or_else(said, |friends| friends.len().to_string().into_bytes());
                Ok([counted.to_string().into_bytes(), listed].join(&b' '))
            }
            // How many friends each player the arguments name has, asked of
            // all of them at once.
            "friends-each" => {
                let players: Vec<NodeId> = (0..call.args().len())
                    .map(|at| node(&call, at))
                    .collect::<Result<_, _>>()?;
                let listed =
                    call.query()
                        .graph()
                        .neighbors_each(&players, FRIEND, Direction::Outgoing);
                replied(listed.map(|each| {
                    let counts: Vec<usize> = each.iter().map(Vec::len).collect();
                    format!("{counts:?}").into_bytes()
                }))
            }
            // How many players know each other in a row, from the first the
            // arguments name to the second.
            "apart" => {
                let (a, b) = (node(&call, 0)?, node(&call, 1)?);
                let path = call
                    .query()
                    .graph()
                    .shortest_path(a, b, FRIEND, Direction::Outgoing);
                replied(path.map(|path| format!("{:?}", path.map(|path| path.len())).into_bytes()))
            }
            // Makes one of the two players the arguments name, the second of
            // whom a third rates: what the first one is and has then.
            "merge" => {
                let (a, b) = (node(&call, 0)?, node(&call, 1)?);
                let mut update = call.update();
                let mut graph = update.graph();
                replied((|| {
                    graph.add_node_label(b, RETIRED)?;
                    graph.add_edge(b, b, FRIEND)?;
                    let c = graph.add_node()?;
                    graph.add_edge_with_value(c, b, RATED, 3.5)?;
                    graph.merge_nodes(a, b)?;
                    let seen = (
                        graph.edges_directed(a, RATED, Direction::Incoming)? == [(c, 3.5)],
                        graph.neighbors(a, FRIEND)? == [a],
                        graph.property(a, LEVEL)?,
                        graph.has_node_label(a, RETIRED)?,
                    );
                    Ok(format!("{seen:?}").into_bytes())
                })())
            }
            // What is found and changed of the players of a level over 5
            // alone, by the two that the arguments name, who are friends, and a
            // new one of too low a level whom both know.
            "grown" => {
                let (a, b) = (node(&call, 0)?, node(&call, 1)?);
                let mut update = call.update();
                replied(grown(&mut update.graph(), [a, b]).map(String::into_bytes))
            }
            // Has the first player the arguments name lead the second, whom
            // nobody that the second one leads may lead.
            "lead" => {
                let (a, b) = (node(&call, 0)?, node(&call, 1)?);
                let led = call.update().graph().add_edge_acyclic(a, b, FRIEND);
                replied(led.map(|()| b"led".to_vec()))
            }
            // Removes the player the first argument names.
            "retire" => {
                let player = node(&call, 0)?;
                replied(
                    call.update()
                        .graph()
                        .remove_node(player)
                        .map(|()| b"gone".to_vec()),
                )
            }
            // What the graph refuses to do to the player the first argument
            // names with labels and a property that go by names, one refusal
            // a line.
            "meddle" => {
                const NAMED: u16 = 1 << 15;
                let player = node(&call, 0)?;
                let mut update = call.update();
                let mut graph = update.graph();
                let refused = [
                    graph.add_node_with_labels(&[NodeLabel::new(NAMED)]).err(),
                    graph.add_node_label(player, NodeLabel::new(NAMED)).err(),
                    graph.remove_node_label(player, NodeLabel::new(NAMED)).err(),
                    graph.add_edge(player, player, EdgeLabel::new(NAMED)).err(),
                    graph
                        .remove_edge(player, player, EdgeLabel::<()>::new(NAMED))
                        .err(),
                    graph
                        .set_property(player, Property::<u32>::new(NAMED), 1)
                        .err(),
                    graph
                        .remove_property(player, Property::<u32>::new(NAMED))
                        .err(),
                ];
                let lines = refused.map(|error| error.map_or_else(|| b"fine".to_vec(), said));
                Ok(lines.join(&b"\n"[..]))
            }
            // Adds a player and a key, then fails.
            "befriend-then-fail" => {
                let mut update = call.update();
                update.put(&raw(), &at(b""), &b"lost".to_vec())?;
                update.graph().add_node()?;
                Err(Failed::with("failed on purpose"))
            }
            // What the graph refuses about the player the first argument
            // names, one refusal a line.
            "misuse" => {
                let player = node(&call, 0)?;
                let gone = NodeId::new(player.partition(), u32::MAX - 1);
                let mut update = call.update();
                let mut graph = update.graph();
                let refused = [
                    graph.set_property(gone, LEVEL, 1).err(),
                    graph
                        .set_property(player, Property::<u8>::new(LEVEL.id()), 1)
                        .err(),
                    graph.set_property(player, Property::<()>::new(9), ()).err(),
                    graph.add_node_label(player, NodeLabel::new(u16::MAX)).err(),
                    graph
                        .property(player, Property::<f32>::new(LEVEL.id()))
                        .err(),
                    graph.edge_value(player, player, RATED).err(),
                ];
                let lines = refused.map(|error| error.map_or_else(|| b"fine".to_vec(), said));
                Ok(lines.join(&b"\n"[..]))
            }
            // Runs until its fuel ends.
            // Says something at each level, the first argument beside one.
            "say" => {
                log::trace!("not kept");
                log::debug!("a detail\nof two lines");
                log::info!("it happened");
                log::warn!(user = call.text(0)?.as_str(), left = 0; "sold out");
                log::error!("it failed");
                Ok(Vec::new())
            }
            // Says something within spans, of which the outer has the first argument.
            "trace" => {
                let player = call.text(0)?;
                let _buy = tracing::info_span!("buy", user = player.as_str()).entered();
                tracing::debug!("asked");
                let _pay = tracing::info_span!("pay", order = 71).entered();
                tracing::warn!(left = 0, "sold out");
                Ok(Vec::new())
            }
            // Says 256 KiB as often as the first argument tells.
            "shout" => {
                let text = "x".repeat(256 << 10);
                for _ in 0..integer(&call, 0, 1) {
                    log::info!("{text}");
                }
                Ok(Vec::new())
            }
            "spin" => loop {
                core::hint::black_box(());
            },
            // Asks for more memory than a call may hold.
            "grow" => Ok(vec![0_u8; 64 << 20].into_iter().take(1).collect()),
            _ => Err(Failed::with("no such procedure")),
        }
    }
}

oleaph_procedure::procedures!(Guest);

/// What there is of `a`, `b` and a third in the part of `graph` that has players
/// of a level over 5 alone, and their friendships, and what may be done there.
fn grown(graph: &mut GraphMut<'_>, [a, b]: [NodeId; 2]) -> Result<String, Error> {
    let low = graph.add_node_with_labels(&[PLAYER])?;
    for (player, level) in [(a, 7), (b, 9), (low, 3)] {
        graph.set_property(player, LEVEL, level)?;
    }
    for (from, to) in [(a, low), (low, b), (b, a)] {
        graph.add_edge(from, to, FRIEND)?;
    }
    graph.add_node_label(a, RETIRED)?;
    let out = Direction::Outgoing;
    let chosen = SubGraph::default().nodes_where(PLAYER, LEVEL, |level| level > 5);
    let mut grown = graph.sub_graph(chosen.edges(FRIEND));
    let read = (
        grown.neighbors(a, FRIEND)? == [b],
        grown.neighbors_each(&[b, a], FRIEND, out)? == [[a], [b]],
        grown.degree(a, FRIEND, out)?,
        grown.contains_edge(a, b, RATED)?,
        grown.edges_directed(a, RATED, out)?.len(),
        grown.neighbors(low, FRIEND).err(),
        grown
            .shortest_path(a, b, FRIEND, out)?
            .map(|path| path.len()),
        grown.node_labels(a)? == [PLAYER],
        grown.property(low, LEVEL).err(),
    );
    let refused = [
        grown.set_property(a, LEVEL, 5).err(),
        grown.remove_property(a, LEVEL).err(),
        grown.remove_node_label(a, PLAYER).err(),
        grown.add_node_with_labels(&[PLAYER]).err(),
        grown.add_edge_with_value(a, b, RATED, 1.0).err(),
        grown.add_edge(a, low, FRIEND).err(),
        grown.remove_node(low).err(),
        grown.merge_nodes(a, low).err(),
    ];
    grown.set_property(a, LEVEL, 6)?;
    let one = grown.sub_graph(SubGraph::default().nodes(RETIRED));
    let none = one.neighbors(a, FRIEND).err();
    let mut retired = graph.sub_graph(SubGraph::default().nodes(RETIRED));
    let new = retired.add_node_near(&[a], &[RETIRED])?;
    let changed = (
        retired.has_node_label(a, PLAYER)?,
        retired.remove_edge(a, new, FRIEND)?,
        retired.add_node_label(new, PLAYER).err(),
        retired.remove_node_label(a, PLAYER)?,
        retired.degree(a, FRIEND, out)?,
        graph.degree(a, FRIEND, out)?,
        graph.property(a, LEVEL)?,
    );
    Ok(format!("{read:?}\n{refused:?}\n{none:?} {changed:?}"))
}

/// Calls itself `depth` times: a sum that no compiler turns into a loop.
fn deep(depth: u64) -> u64 {
    match depth.checked_sub(1) {
        Some(left) => deep(left).rotate_left(7) ^ depth,
        None => 0,
    }
}
