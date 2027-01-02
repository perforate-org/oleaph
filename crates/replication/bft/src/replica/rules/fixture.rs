//! An app the tests of the rules install, and a ledger that has it. One
//! interpreter serves every test of the process.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use oleaph_beacon::Value;
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_data::{BadFormats, Formats, marked, unmarked};
use oleaph_graph::Change;
use oleaph_shard::{Epoch, Shard, ShardId, ShardState};
use oleaph_storage::{
    Abort, AppName, Asking, Body, Call, Calling, Chance, Command, Deadline, Digest, Duty, End,
    Install, Interpret, Interpreted, KvState, Language, Level, Library, Lines, LogEntry, Mail,
    Message, Method, Outcall, Place, Published, Readiness, Recipient, Request, Said, Scribe,
    SpaceId, Span, WriteBatch,
};

use crate::committee::{Domain, Vouchers};
use crate::fixture::{Tick, caller, certificate, committee, ingress, kept, tick, vouchers};
use crate::order::{Docket, Order, SignedIngress};
use crate::replica::certified::{Certified, Proof};
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::rules::apps::Sitting;
use crate::replica::terms::{Setting, Terms};
use crate::view::Time;

/// The app's procedure `tells` writes `n`, replies who called, and burns
/// what its first argument says.
///
/// The others ask for something, or note what came of it: `later`
/// sets a timer for the moment its argument says, whose handler may touch
/// the keys under the prefixes it names after that, `tell` sends a message
/// to the procedure `hear` of the app its argument names, for the keys
/// under the prefixes it names after what `hear` is to burn, `tire` sets a
/// timer for the first second that has `hear` burn its argument, `fetch` a
/// request to the web, and each has `note` take the answer, which writes
/// its last argument. `hear` burns its first argument and replies `heard`,
/// and `post` publishes as many messages as its argument says, each its
/// number, on the channel `room`, and prints how many. Told `far`, `hear` sets a timer instead,
/// whose handler may touch what starts with `said`. `adds` burns its first
/// argument and makes the value of each key its others name one longer. `steps`
/// does what its argument says, step after step, as [`step_of`] has it. `sets`
/// has that done once something came: after `timer|` or `web|` by what hears of
/// it, and after `message|` first by what gets the message, then, after another
/// `|`, by what hears the reply, and after one more is what the former may
/// touch. What `steps` ends with is `done`, and
/// replies `done`.
///
/// Its setup keeps what it is told as `config`, and fails if that is `fails`.
/// That of the body `thirsty` burns ten million.
struct Shop;

/// The bodies the interpreter was to make ready.
static PREPARED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Keeps what the replicas of this process log.
#[derive(Debug)]
struct Notebook;

/// What they logged: the shard, and the lines.
static LOGGED: Mutex<Vec<(u64, Vec<String>)>> = Mutex::new(Vec::new());

impl Scribe for Notebook {
    fn log(&self, _place: Place, app: &AppName, entry: LogEntry) {
        assert_eq!(app, &shop());
        LOGGED.lock().unwrap().push((entry.shard(), said(&entry)));
    }
}

/// The lines of `entry`.
pub(crate) fn said(entry: &LogEntry) -> Vec<String> {
    let lines = entry.lines().iter();
    lines.map(|line| line.text().to_owned()).collect()
}

/// How often the shard `shard` logged `line` alone so far, by any replica.
pub(crate) fn logged(shard: u64, line: &str) -> usize {
    let logged = LOGGED.lock().unwrap();
    let is_it = |(on, said): &&(u64, Vec<String>)| *on == shard && *said == [line];
    logged.iter().filter(is_it).count()
}

/// The first key each run of `adds` was to add to, and the name of each
/// procedure of [`DRAWS`] that ran.
static RUNS: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// How often the interpreter ran `adds` for `key` first, or a procedure of
/// [`DRAWS`] of that name.
pub(crate) fn runs(key: &str) -> usize {
    let runs = RUNS.lock().unwrap();
    runs.iter().filter(|each| *each == key.as_bytes()).count()
}

/// Whether the interpreter was to make `body` ready.
pub(crate) fn prepared(body: &[u8]) -> bool {
    PREPARED.lock().unwrap().iter().any(|each| each == body)
}

/// Has this process run the app from now on.
pub(crate) fn interpreting() {
    static NOTEBOOK: LazyLock<Arc<dyn Scribe>> = LazyLock::new(|| Arc::new(Notebook));
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Shop));
    let _kept = oleaph_storage::log_with(Arc::downgrade(&NOTEBOOK));
}

/// The key that the app `call` calls keeps `key` under.
fn own(call: &Call, key: &[u8]) -> Vec<u8> {
    [call.area().unwrap_or_default().as_slice(), key].concat()
}

/// Runs the procedure `adds`, which replies how long each value then is.
fn adds(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
    let Some((burns, keys)) = call.args().split_first() else {
        return Interpreted::Failed(b"nothing to add".to_vec());
    };
    RUNS.lock().unwrap().extend(keys.first().cloned());
    session.ran(
        String::from_utf8_lossy(burns).parse().unwrap_or(0),
        Lines::NONE,
    );
    let mut reply = String::new();
    for key in keys {
        let key = own(call, key);
        let Ok(value) = session.value(&key) else {
            return Interpreted::Failed(b"not told".to_vec());
        };
        let longer = value.map_or(1, |value| value.len().saturating_add(1));
        reply.push_str(&longer.to_string());
        reply.push(' ');
        session.write(WriteBatch::new().put(key, vec![b'.'; longer]));
    }
    Interpreted::Replied(reply.into_bytes())
}

/// What one `step` of `call` comes to, if the call ends there: `read`, `write`
/// and `free` a key, which ends it if somebody has that, `far`, which sets a timer
/// whose handler may touch what starts with a name, `bet` and `deal`, which
/// pay what `chance` and the number of the call say, or `pay`, `tip` and `look`, of which the last may be sent
/// twice: it ends with why there was no answer.
fn step_of(
    (call, chance): (&Call, Chance),
    session: &mut Calling<'_, '_>,
    step: &str,
) -> Option<Interpreted> {
    let (what, name) = step.split_once(' ').unwrap_or((step, ""));
    let key = own(call, name.as_bytes());
    let method = match what {
        "read" => {
            let _read = session.value(&key).ok()?;
            return None;
        }
        "free" => {
            let taken = session.value(&key).ok()?;
            return taken.map(|_| Interpreted::Replied(b"taken".to_vec()));
        }
        "write" => {
            session.write(WriteBatch::new().put(key, "x"));
            return None;
        }
        "far" => {
            let far = Outcall::to(Recipient::Later(Deadline::ZERO), b"note");
            session.call_out(far.with_prefixes(vec![name.as_bytes().to_vec()]));
            return None;
        }
        "draw" => {
            let place = session.place(&[]).ok()?;
            let labels = Vec::new();
            let _drawn = session
                .change_graph(Change::PlaceNode { place, labels })
                .ok()?;
            return None;
        }
        "bet" => match chance {
            Chance::Drawn([first, ..]) => {
                let pays = format!("pay {name}{first}");
                return step_of((call, chance), session, &pays);
            }
            Chance::Missing => {
                let _unread = session.stop(Abort::Undrawn);
                return Some(Interpreted::Failed(b"undrawn".to_vec()));
            }
            other @ (Chance::Call | Chance::Given(_) | _) => panic!("{other:?}"),
        },
        "deal" => {
            let pays = format!("pay {name}{:?}", call.request());
            return step_of((call, chance), session, &pays);
        }
        "pay" => Method::Post,
        "tip" => Method::Put,
        _ => Method::Get,
    };
    let mut asking = Asking::new(call.answers().cloned());
    let request = Request::new(method, &format!("https://example.com/{name}"), 100);
    let said = match asking.ask(request).unwrap() {
        Some((_at, Ok(_))) => return None,
        Some((_at, Err(unanswered))) => {
            Interpreted::Replied(format!("{unanswered:?}").into_bytes())
        }
        None => Interpreted::Failed(session.want(asking.wanted()?)),
    };
    Some(said)
}

/// Does what `text` says, step after step.
fn steps(call: (&Call, Chance), session: &mut Calling<'_, '_>, text: &str) -> Interpreted {
    let mut steps = text.split(", ");
    let ended = steps.find_map(|step| step_of(call, session, step));
    ended.unwrap_or_else(|| Interpreted::Replied(b"done".to_vec()))
}

/// What `sets` asks for that is told `text`, and the steps of what hears of it.
fn sets(text: &str) -> (Recipient, Vec<u8>) {
    let mut words = text.split('|').map(|word| word.as_bytes().to_vec());
    let what = words.next().unwrap_or_default();
    let mut next = || words.next().unwrap_or_default();
    let does = next();
    match what.as_slice() {
        b"timer" => (Recipient::Later(Deadline::ZERO), does),
        b"mail" => (mail("bot 60000").0, does),
        b"web" => {
            let request = Request::new(Method::Get, "https://example.com/", 100);
            (Recipient::Web(request), does)
        }
        _ => {
            let (then, reached) = (next(), next());
            let reached = Some(reached).filter(|reached| !reached.is_empty());
            let reached = reached.into_iter().collect();
            let message = Message::new(shop(), b"steps", reached, vec![does]);
            (Recipient::App(message), then)
        }
    }
}

/// Runs any procedure of [`DRAWS`].
fn draws(body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
    let name = call.procedure_name().unwrap_or_default();
    RUNS.lock().unwrap().push(own(call, name));
    let drawn = match body.chance() {
        Chance::Drawn(value) => value.to_vec(),
        Chance::Missing => {
            let _unread = session.stop(Abort::Undrawn);
            return Interpreted::Failed(b"undrawn".to_vec());
        }
        Chance::Call | _ => b"known".to_vec(),
    };
    let beside = call.keys().first().cloned().unwrap_or_default();
    let kept = own(call, &[beside.as_slice(), b"drawn"].concat());
    session.write(WriteBatch::new().put(kept, drawn.clone()));
    Interpreted::Replied(drawn)
}

/// What `text` has sent to a daemon, for as many milliseconds as it says, with as
/// many bytes, and the keys it is handled among: those that start with the rest.
fn mail(text: &str) -> (Recipient, Vec<Vec<u8>>) {
    let mut words = text.split(' ');
    let daemon = words.next().unwrap();
    let millis = words.next().map_or(0, |millis| millis.parse().unwrap());
    let bytes = words.next().map_or(0, |bytes| bytes.parse().unwrap());
    let request = Request::new(Method::Get, "/", 100);
    let request = request.with_body(vec![b'.'; bytes]);
    let life = Duration::from_millis(millis);
    let mail = Mail::new(daemon.parse().unwrap(), request).within(life);
    let given = words.map(|prefix| prefix.as_bytes().to_vec()).collect();
    (Recipient::Daemon(mail), given)
}

impl Interpret for Shop {
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let is_later = call.procedure_name() == Some(b"later");
        if body.bytes() == DRAWS && !is_later {
            return draws(body, call, session);
        }
        let arg = call.args().first().cloned().unwrap_or_default();
        let text = String::from_utf8(arg).unwrap_or_default();
        let mut prefixes = call.keys().to_vec();
        let to = match call.procedure_name() {
            Some(b"later") => {
                let mut words = text.split(' ');
                let due = words.next().and_then(|due| due.parse().ok());
                let given: Vec<Vec<u8>> = words.map(|prefix| prefix.as_bytes().to_vec()).collect();
                if !given.is_empty() {
                    prefixes = given;
                }
                Recipient::Later(Deadline::from_millis(due.unwrap_or(0)))
            }
            Some(b"tell") => {
                let mut words = text.split(' ');
                let app = words.next().unwrap_or_default().parse().unwrap();
                let args = vec![words.next().unwrap_or("0").as_bytes().to_vec()];
                let reached = words.map(|prefix| prefix.as_bytes().to_vec()).collect();
                Recipient::App(Message::new(app, b"hear", reached, args))
            }
            Some(b"fetch") => {
                let method = Method::Get;
                Recipient::Web(Request::new(method, "https://example.com/", 100))
            }
            Some(b"mail") => {
                let (mail, given) = mail(&text);
                if !given.is_empty() {
                    prefixes = given;
                }
                mail
            }
            Some(b"tells") => {
                session.ran(text.parse().unwrap_or(0), Lines::NONE);
                session.write(WriteBatch::new().put(own(call, b"n"), b"1".to_vec()));
                return Interpreted::Replied(format!("{:?}", call.caller()).into_bytes());
            }
            Some(b"adds") => return adds(call, session),
            Some(b"steps") => return steps((call, body.chance()), session, &text),
            Some(b"sets") => {
                let (to, then) = sets(&text);
                let outcall = Outcall::to(to, b"steps").with_context(then);
                session.call_out(outcall.with_prefixes(prefixes));
                return Interpreted::Replied(Vec::new());
            }
            // Keeps the second under the first.
            Some(b"keeps") => {
                if let [key, value] = call.args() {
                    session.write(WriteBatch::new().put(own(call, key), value.clone()));
                }
                return Interpreted::Replied(Vec::new());
            }
            // Replies as many KiB as it is told.
            Some(b"recite") => {
                let kibibytes: usize = text.parse().unwrap_or(0);
                return Interpreted::Replied(vec![b'.'; kibibytes << 10]);
            }
            Some(b"post") => {
                let mut lines = Lines::NONE;
                lines.push(Level::Info, &format!("posting {text}"));
                session.ran(0, lines);
                for number in 0..text.parse().unwrap_or(0_u32) {
                    let said = Said::Text(number.to_string().into());
                    session.publish(Published::new("room", said));
                }
                return Interpreted::Replied(Vec::new());
            }
            // What it asks for is handled among the keys that start with `said`.
            Some(b"hear") if text == "far" => {
                let far = Outcall::to(Recipient::Later(Deadline::ZERO), b"note");
                session.call_out(far.with_prefixes(vec![b"said".to_vec()]));
                return Interpreted::Replied(b"heard far".to_vec());
            }
            Some(b"tire") => {
                let due = Recipient::Later(Deadline::from_millis(1000));
                let hear = Outcall::to(due, b"hear").with_context(text.into_bytes());
                session.call_out(hear.with_prefixes(prefixes));
                return Interpreted::Replied(Vec::new());
            }
            Some(b"hear") => {
                session.ran(text.parse().unwrap_or(0), Lines::NONE);
                return Interpreted::Replied(b"heard".to_vec());
            }
            _ => {
                let said = call.args().join(&b' ');
                let count = session.value(&own(call, b"count")).ok().flatten();
                let notes = count.map_or(1, |count| count.len().saturating_add(1));
                let batch = WriteBatch::new()
                    .put(own(call, b"said"), said)
                    .put(own(call, b"count"), vec![b'.'; notes]);
                session.write(batch);
                return Interpreted::Replied(Vec::new());
            }
        };
        let outcall = Outcall::to(to, b"note").with_context(b"ctx".to_vec());
        session.call_out(outcall.with_prefixes(prefixes));
        Interpreted::Replied(Vec::new())
    }

    /// The bodies `asks anew` and `asks for good` say that their values under `m`
    /// changed once, the latter without a way back.
    fn formats(&self, body: Body<'_>) -> Result<Formats, String> {
        let says = match body.bytes() {
            ANEW => "map 6d 1 2",
            FOR_GOOD => "map 6d 1 2!",
            _ => "",
        };
        says.parse().map_err(|bad: BadFormats| bad.to_string())
    }

    /// Puts the values that it is given in the format it writes, as they are.
    fn own(
        &self,
        duty: Duty,
        body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        if duty == Duty::Setup {
            if body.bytes() == THIRSTY {
                session.ran(10_000_000, Lines::NONE);
            }
            let told = call.args().first().filter(|told| !told.is_empty())?;
            if told == b"fails" {
                return Some(Interpreted::Failed(b"told to fail".to_vec()));
            }
            let key = [call.app_name()?.area(), b"config".to_vec()].concat();
            session.write(WriteBatch::new().put(key, told.clone()));
            return Some(Interpreted::Replied(Vec::new()));
        }
        if duty != Duty::Rewriting {
            return None;
        }
        let values = call.args().iter().skip(1).step_by(2);
        let keys = call.args().iter().step_by(2);
        let area = call.area()?;
        let batch = keys
            .map(|key| [area.as_slice(), key].concat())
            .zip(values)
            .fold(WriteBatch::new(), |batch, (key, value)| {
                let (_, value) = unmarked(value).unwrap();
                batch.put(key, marked(body.writing(), value.to_vec()))
            });
        session.write(batch);
        Some(Interpreted::Replied(Vec::new()))
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }

    fn prepare(&self, digest: Digest, body: Arc<[u8]>) -> Readiness {
        assert!(digest.names_component(&body), "of its digest");
        PREPARED.lock().unwrap().push(body.to_vec());
        Readiness::Ready
    }
}

pub(crate) fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// The fuel that `tells` burns besides what it is told to: a unit for the one
/// byte it writes.
pub(crate) const TOLD: u64 = 1;

/// Calls `procedure` of the app with `arg`.
pub(crate) fn called(procedure: &str, arg: &str) -> Command {
    let args = vec![arg.as_bytes().to_vec()];
    let procedure = procedure.as_bytes().to_vec();
    Command::Call(Call::app(shop(), procedure, Vec::new(), args))
}

/// The body of a version of the app whose data changed its format.
pub(crate) const ANEW: &[u8] = b"asks anew";

/// The body of a version of the app whose calls all draw a random value, reply
/// it and keep it as `drawn`.
pub(crate) const DRAWS: &[u8] = b"draws";

/// The body of an app that cannot write the first format.
pub(crate) const FOR_GOOD: &[u8] = b"asks for good";

/// Installs the app.
pub(crate) fn install() -> Command {
    Command::Install(Install::App {
        app: shop(),
        body: b"asks".to_vec(),
    })
}

/// `ledger`, whose controller is the tests' client.
pub(crate) fn controlled(ledger: Ledger) -> Ledger {
    ledger.on(controlling(Terms::first()))
}

/// `terms`, with the tests' client as a controller, whose app this process
/// then runs.
pub(crate) fn controlling(terms: Terms) -> Terms {
    interpreting();
    let me = oleaph_crypto::Principal::of(&caller().verifying_key());
    terms.with(Setting::Control(me))
}

/// A ledger with the app installed, by its controller.
pub(crate) fn installed() -> Ledger {
    let mut ledger = controlled(Ledger::new(ShardState::default()));
    let _installed = ledger.apply(&tick(0, vec![install()]), &vouchers());
    ledger
}

/// Shard `id` of two: shard 1 holds the keys before `half`, shard 2 the
/// rest.
pub(crate) fn side(half: &[u8], id: u64) -> Shard {
    let span = if id == 1 {
        Span::new("", End::Before(half.to_vec()))
    } else {
        Span::new(half, End::Unbounded)
    };
    Shard::new(
        SpaceId::DEFAULT,
        ShardId::new(id),
        span.unwrap(),
        Epoch::ZERO,
    )
}

/// Shard `id` of two, as [`side`], on `terms`, on which the tests' client
/// installed the app.
pub(crate) fn sided(half: &[u8], id: u64, terms: Terms) -> Ledger {
    let shard = side(half, id);
    let state = ShardState::new(shard.clone(), KvState::default());
    let mut ledger = Ledger::new(state).on(controlling(terms));
    let order = Order::Command(signed_for(&shard, &install(), 1)).encode();
    let installed = apply(&mut ledger, order);
    assert!(matches!(installed, Settled::Applied(_)), "{installed:?}");
    ledger
}

/// The domain the committee of shard `id` signs in.
fn domain(id: u64) -> Domain {
    Domain::new([u8::try_from(id).unwrap(); 32])
}

/// The committee of shard `id`.
pub(crate) fn peer(id: u64) -> Vouchers {
    Vouchers::new(crate::view::Epoch::FIRST, committee(), domain(id))
}

/// Terms that prove, believing the committees of shards 1 and 2.
pub(crate) fn proving() -> Terms {
    [1, 2]
        .into_iter()
        .fold(Terms::first().with(Setting::Prove), |terms, id| {
            terms.with(Setting::Peer(ShardId::new(id), SpaceId::DEFAULT, peer(id)))
        })
}

/// `proof` of what `ledger`, of shard `id`, holds, which nodes 1 and 2 say
/// they applied.
pub(crate) fn vouched(ledger: &Ledger, id: u64, proof: Proof) -> Certified {
    let certificate = certificate(ledger, &[1, 2, 3], domain(id), Time::new(1));
    Certified::new(proof, certificate)
}

/// What `does` makes of the seat of `node`, which hears every other.
pub(crate) fn seated<T>(node: u64, does: impl FnOnce(Sitting<'_>) -> T) -> T {
    does(Sitting::new(
        NodeId::new(node),
        &committee(),
        &BTreeSet::new(),
    ))
}

/// `command` for `shard`, signed by the tests' client under `nonce`.
pub(crate) fn signed_for(shard: &Shard, command: &Command, nonce: u8) -> SignedIngress {
    signed_until(shard, (command, nonce), 100)
}

/// The same, with time enough to await an answer.
pub(crate) fn awaited_for(shard: &Shard, command: &Command, nonce: u8) -> SignedIngress {
    signed_until(
        shard,
        (command, nonce),
        Deadline::from_millis(60_000).nanos(),
    )
}

/// As [`signed_for`], of an ingress that expires at `expiry`.
fn signed_until(shard: &Shard, (command, nonce): (&Command, u8), expiry: u64) -> SignedIngress {
    let payload = command.clone().encode().unwrap().payload().to_vec();
    SignedIngress::sign(&caller(), &kept(shard), ingress(expiry, nonce, payload))
}

/// What became of `order` alone in the next block of `ledger`.
pub(crate) fn apply(ledger: &mut Ledger, order: Vec<u8>) -> Settled {
    let view = ledger.height().get().checked_add(1).unwrap();
    let block = Tick::at(Time::new(view), vec![order]);
    ledger.apply(&block, &vouchers()).remove(0)
}

/// What became of the orders of `tick`, the next height of `ledger`, whose
/// committee dealt: one that has a random value, all of whose bytes are `picks`.
pub(crate) fn with_value(ledger: &mut Ledger, tick: &Tick, picks: u8) -> Vec<Settled> {
    let value = Value::decode(&mut Reader::new(&[picks; 32])).unwrap();
    let asking = tick.commands().map(|order| Docket::from(order).asking());
    let dockets: Vec<Docket> = asking.collect();
    let settled = ledger.run(tick.time(), &dockets, &vouchers(), Some(value));
    let mut settled = settled.unwrap();
    ledger.hand_on(&mut settled).unwrap();
    ledger.name().unwrap();
    settled
}

/// Jobs of a CI service, whose tokens the tests sign.
pub(crate) mod jobs {
    use std::sync::LazyLock;

    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use oleaph_jobs::{
        Ask, Contents, Grant, Issuer, Publisher, PublisherId, Right, ServiceKey, Source,
    };
    use oleaph_storage::Digest;

    /// When the tests begin, in seconds since 1970.
    pub(crate) const START: u64 = 1_800_000_000;
    /// For how long their tokens hold, in seconds.
    pub(crate) const HOLDS: u64 = 300;

    static PAIR: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

    pub(crate) fn modulus() -> Vec<u8> {
        let der = PAIR.public_key().as_ref();
        let rest = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
        rest.last_chunk::<256>().unwrap().to_vec()
    }

    pub(crate) fn service_key(id: &str, modulus: Vec<u8>) -> ServiceKey {
        ServiceKey::new(id.to_owned(), modulus).unwrap()
    }

    /// The jobs for pushes to the main branch of a repository.
    pub(crate) fn jobs(grant: Grant) -> Publisher {
        let workflow = ".github/workflows/deploy.yml".to_owned();
        Publisher::new(Issuer::github(), 74, 65, workflow, grant).unwrap()
    }

    pub(crate) fn main() -> Source {
        Source::Branch("main".to_owned())
    }

    /// What `publisher` asks for with `right` after `turn` changes: `body`.
    pub(crate) fn ask(publisher: PublisherId, (right, turn): (Right, u64), body: &[u8]) -> Ask {
        Ask::new(publisher, right, contents(body), turn)
    }

    /// What there is to ask for in the version `body`.
    pub(crate) fn contents(body: &[u8]) -> Contents {
        let body = Digest::component(body).bytes().try_into().unwrap();
        Contents::new(body, [7; 32])
    }

    /// The token of a job that `id` tells from others, for a push to the main
    /// branch, for `ask`: from `at` on, in seconds since 1970.
    pub(crate) fn token(id: &str, ask: &Ask, at: u64) -> String {
        let header = r#"{"alg":"RS256","kid":"k"}"#;
        let claims = format!(
            r#"{{"jti":"{id}","aud":"{}","iss":"{}","ref":"refs/heads/main","ref_type":"branch",
            "event_name":"push","sha":"a","run_id":"9","actor_id":"1","repository":"octo/shop",
            "repository_id":"74","repository_owner_id":"65",
            "workflow_ref":"octo/shop/.github/workflows/deploy.yml@refs/heads/main",
            "nbf":{at},"iat":{at},"exp":{}}}"#,
            ask.audience(),
            Issuer::github().url(),
            at.saturating_add(HOLDS),
        );
        let [header, claims] = [header, &claims].map(|part| URL_SAFE_NO_PAD.encode(part));
        let message = format!("{header}.{claims}");
        let mut signature = vec![0; PAIR.public_modulus_len()];
        let random = SystemRandom::new();
        PAIR.sign(
            &RSA_PKCS1_SHA256,
            &random,
            message.as_bytes(),
            &mut signature,
        )
        .unwrap();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

/// The body of a version of the app whose setup burns.
const THIRSTY: &[u8] = b"thirsty";
