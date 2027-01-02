//! Oleaph DB's client.
//!
//! A client is not a replica. It reads at a version it chose, so its reads
//! need no lock, and it writes by handing the shard's leader a
//! [`Command`](oleaph_storage::Command): a write batch, a transaction
//! that commits only if what it read did not change, or a step of a
//! transaction across shards. The leader replicates the command and
//! answers with its [`Outcome`](oleaph_storage::Outcome). A node that
//! does not lead names the leader it knows of.
//!
//! - [`Request`] and [`Reply`] are what a client and a node say, and
//!   [`answer`] is how a node answers from its replica.
//! - [`Client`] finds the shards and their leaders over the network. It
//!   believes a Byzantine fault tolerant shard's reads only when enough of
//!   its committee answer alike.
//! - [`Direct`] reads, writes and changes keys one shard at a time, each
//!   write one command in the shard's log.
//! - [`Coordinator`] runs transactions across shards in two phases, and
//!   [`Collector`] forgets their decisions once no one can ask about
//!   them. Both reach the shards through [`Shards`], so a simulation
//!   runs the same code on its replicas.

mod across;
mod client;
mod direct;
#[cfg(feature = "bft")]
mod proved;
mod remote;
mod shards;
#[cfg(feature = "bft")]
mod signed;
#[cfg(feature = "bft")]
mod terms;

pub use across::collect::{Collected, Collector};
pub use across::flush::{Round, Unflushed, flush};
pub use across::resolve::{resolve, resolve_expired};
pub use across::{Across, BFT_LOCK_TTL, Coordinator, LOCK_TTL, Mixed, Transacted};
pub use client::Client;
#[cfg(feature = "bft")]
pub use client::{
    Carriage, Carried, Lodging, Occupants, Returning, Uncarried, Unopened, Unresolved,
};
pub use direct::installs::Controller;
#[cfg(feature = "bft")]
pub use direct::installs::bearer::{Bearer, Brought, Cargo};
pub use direct::{
    Audited, Basis, Direct, Errand, Fate, Fetches, Moment, Next, Page, Returned, Seats, Snapshot,
    Stake, Tries, Unmade, Watched,
};
pub use oleaph_graph::{Common, Step};
pub use oleaph_storage::{Hit, MOST_HITS};
#[cfg(feature = "json")]
pub use remote::json;
pub use remote::{
    ASKED_PASSAGES, Answered, Applied, AsOf, Ask, Asking, Call, Came, Changes, Chosen, Chunk,
    ChunkName, Depth, Faced, Findings, Fit, Fits, Grasp, Hearing, Heed, Holding, Indexed, Indexing,
    JUDGE_PATIENCE, Judging, Kept, Known, Leaf, Live, Look, MOST_CHUNK, MOST_JUDGED, MOST_LATEST,
    MOST_LEFT, MOST_PROCEDURES, MOST_RANKED, MailPlace, Mind, ModelDigest, Moved, Moving,
    NotAChunkName, NotAPart, Noted, Part, Parted, Parting, Piece, Place, Placed, Procedure,
    Progress, Proof, Publishing, Quality, Query, Ranked, Ranking, Read, Rehearsal, Rehearse,
    Rehearsed, Reply, Request, Routed, Search, Share, Sharing, Sight, Since, Slice, Sliced,
    Slicing, Sorted, Sought, Standing, Status, Stopped, Swept, Told, UnknownQuality, Until, Walk,
    Walked, What, Wording, answer, answer_indexed, unsettled,
};
pub use shards::reach::{Mismatch, Reach, Unheard};
pub use shards::results::{Drawn, Later, Remains, Results, Work};
pub use shards::time::Time;
pub use shards::untold::{Task, Untold};
pub use shards::voices::{Attended, Trusting, Voice};
pub use shards::{Ended, Error, Shards, Witnesses};
#[cfg(feature = "bft")]
pub use signed::{Admitted, Introduction, Signer, admit_guest, answer_bft};

/// An app and an interpreter of it, for the tests of this crate.
#[cfg(test)]
mod fixture {
    use std::ops::Bound;
    use std::sync::{Arc, OnceLock};

    use lara_graph::{Direction, EdgeLabel, NodeLabel};
    use oleaph_data::{BadFormats, Formats};
    use oleaph_graph::{
        Answer, Applied, Change, Ends, Found, GlobalVertexId, GraphRead, Neighbors, Vgp,
    };
    use oleaph_shard::ShardId;
    use oleaph_storage::group;
    use oleaph_storage::{
        Abort, AppName, Asking, Body, Call, Calling, Chance, Deadline, Digest, End, Face, Hit,
        Interpret, Interpreted, Language, Level, Library, Lines, LogEntry, Mail, Method, Outcall,
        Place, Published, Readiness, Recalled, Recipient, Request, Said, Scribe, Seek, Span,
        Unread, WriteBatch,
    };
    use parking_lot::Mutex;

    /// Runs a procedure by its name: `put` writes `1` to each key its
    /// arguments name, and replies `ok`; `cry` does the same and prints `sold`; `get` replies the value of the key its argument names,
    /// `@` and the moment it is told; `all` replies every value of the app;
    /// `copy` writes the value of the key its first argument names to each
    /// key the others name, and replies it; `kept` replies the value of the key its argument names, as a
    /// result that is kept, after how it has it; `find` replies what a search for its argument finds; `given` replies what it is [`given`]; `node` adds a vertex and
    /// replies it, or fails given an argument; `there` replies whether
    /// the vertex its argument names is there; `link` adds an edge from
    /// the vertex its first argument names to the one the second does, and
    /// replies what the first leads to; `join` adds a vertex that those its
    /// arguments name lead to, and replies it; `reach` replies what those lead to
    /// that the vertex its argument names leads to; `shelve` replies every
    /// vertex with what the key beside it holds; `later` sets a timer for each
    /// of its arguments, whose handler declares the prefix it is, and replies
    /// `ok`; `mail` sends the daemon its argument names a mail; `both` sets one
    /// whose handler declares them all; `rang`, that handler, writes `rang` to each prefix it
    /// declares, and replies `ok`; `add` adds its argument to what a key of its area counts, and
    /// `tell` replies that; `draw` writes `1` to each key its arguments name, and replies what it may
    /// draw random values from, or stops where that is nothing; `say` publishes, and replies `ok`;
    /// and `steps` does what its arguments say: `read k`, `write k`, `pay`, `tip`, `bet`, which pays
    /// what it draws, `look`, or `free k`, which ends the call unless nobody has `k`.
    struct Shop;

    impl Interpret for Shop {
        fn interpret(
            &self,
            body: Body<'_>,
            call: &Call,
            session: &mut Calling<'_, '_>,
        ) -> Interpreted {
            if call.procedure_name() == Some(b"cry") {
                let mut lines = Lines::default();
                lines.push(Level::Info, "sold");
                session.ran(0, lines);
            }
            match call.procedure_name() {
                Some(b"steps") => {
                    let mut steps = call.args().iter();
                    let ended = steps.find_map(|step| step_of((call, &body), session, step));
                    return ended.unwrap_or_else(|| Interpreted::Replied(b"done".to_vec()));
                }
                Some(b"put" | b"cry") => session.write(
                    call.args()
                        .iter()
                        .fold(WriteBatch::new(), |batch, key| batch.put(key.clone(), "1")),
                ),
                Some(b"get") => {
                    let key = call.args().first().cloned().unwrap_or_default();
                    let value = session.value(&key).ok().flatten().unwrap_or_default();
                    let told = format!("@{}", session.now().millis());
                    return Interpreted::Replied([value, told.into_bytes()].concat());
                }
                Some(b"all") => {
                    let area = call.area().unwrap_or_default();
                    let past = End::past_prefix(&area);
                    let start = Bound::Included(area.as_slice());
                    let entries = session.entries(start, past.bound()).unwrap_or_default();
                    let values = entries.into_iter().flat_map(|(_, value)| value);
                    return Interpreted::Replied(values.collect());
                }
                Some(b"copy") => {
                    let mut keys = call.args().iter().cloned();
                    let from = keys.next().unwrap_or_default();
                    let value = session.value(&from).ok().flatten().unwrap_or_default();
                    let put = |batch: WriteBatch, key| batch.put(key, value.clone());
                    session.write(keys.fold(WriteBatch::new(), put));
                    return Interpreted::Replied(value);
                }
                Some(b"later") => {
                    let timer = Outcall::to(Recipient::Later(Deadline::ZERO), b"rang");
                    let on = |prefix: &Vec<u8>| timer.clone().with_prefixes(vec![prefix.clone()]);
                    call.args()
                        .iter()
                        .map(on)
                        .for_each(|at| session.call_out(at));
                }
                Some(b"both") => {
                    let timer = Outcall::to(Recipient::Later(Deadline::ZERO), b"rang");
                    session.call_out(timer.with_prefixes(call.args().to_vec()));
                }
                Some(b"mail") => {
                    let daemon = call.args().first().cloned().unwrap_or_default();
                    let daemon = String::from_utf8(daemon).unwrap().parse().unwrap();
                    let mail = Mail::new(daemon, Request::new(Method::Get, "/", 100));
                    session.call_out(Outcall::to(Recipient::Daemon(mail), b"rang"));
                }
                Some(b"rang") => {
                    let area = call.area().unwrap_or_default();
                    let keys = call
                        .keys()
                        .iter()
                        .map(|key| [&area, key.as_slice()].concat());
                    session
                        .write(keys.fold(WriteBatch::new(), |batch, key| batch.put(key, "rang")));
                }
                Some(b"add") => {
                    let own = counted(call);
                    let held = session.value(&own).ok().flatten().unwrap_or_default();
                    let more = call.args().first().cloned().unwrap_or_default();
                    session.write(WriteBatch::new().put(own, [held, more].concat()));
                }
                Some(b"tell") => {
                    let held = session.value(&counted(call)).ok().flatten();
                    return Interpreted::Replied(held.unwrap_or_default());
                }
                Some(b"kept") => return kept(call, session),
                Some(b"find") => return find(call, session),
                Some(b"given") => return Interpreted::Replied(given(&body)),
                Some(b"draw") => return draw(call, &body, session),
                Some(b"node") => return node(call, session),
                Some(b"there") => return there(call, session),
                Some(b"link") => return link(call, session),
                Some(b"reach") => return reach(call, session),
                Some(b"shelve") => return shelve(session),
                Some(b"tag") => return tag(call, session),
                Some(b"join") => return join(call, session),
                _ => session.publish(Published::new("news", Said::Text("hi".into()))),
            }
            Interpreted::Replied(b"ok".to_vec())
        }

        fn register(&self, _code: &[u8]) -> Result<Library, String> {
            Err("no libraries".to_owned())
        }

        fn readiness(&self, digest: Digest) -> Option<Readiness> {
            (digest != Digest::component(UNTOLD)).then_some(Readiness::Ready)
        }

        fn formats(&self, body: Body<'_>) -> Result<Formats, String> {
            let says = if body.bytes() == ANEW {
                "map 6d 1 2!"
            } else {
                ""
            };
            says.parse().map_err(|bad: BadFormats| bad.to_string())
        }

        fn face(&self, body: Body<'_>) -> Face {
            if body.bytes() == b"handler" {
                Face::Handler
            } else {
                Face::Procedures
            }
        }
    }

    /// Replies what the values it draws are made of, and writes the keys it is
    /// given.
    fn draw(call: &Call, body: &Body<'_>, session: &mut Calling<'_, '_>) -> Interpreted {
        if body.chance() == Chance::Missing {
            let _unread = session.stop(Abort::Undrawn);
        }
        let put = |batch: WriteBatch, key: &Vec<u8>| batch.put(key.clone(), "1");
        session.write(call.args().iter().fold(WriteBatch::new(), put));
        Interpreted::Replied(format!("{:?}", body.chance()).into_bytes())
    }

    /// How much a call of `body` may burn, and who waits for it.
    pub(crate) fn given(body: &Body<'_>) -> Vec<u8> {
        format!("{} {:?}", body.fuel(), body.awaited()).into_bytes()
    }

    /// A body this process was not told to prepare.
    pub(crate) const UNTOLD: &[u8] = b"untold";

    /// The body of an app whose data changed its format, with no way back.
    pub(crate) const ANEW: &[u8] = b"procedures anew";

    /// Replies the value of the key its argument names, or of what its area
    /// counts, as a result to keep,
    /// after whether that was kept, was made now or can be kept nowhere.
    fn kept(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let key = call.args().first().cloned();
        let key = key.unwrap_or_else(|| counted(call));
        let recalled = session.recall(&key).unwrap_or(Recalled::Nowhere);
        if let Recalled::Kept(result) = recalled {
            return Interpreted::Replied([b"kept ", &*result].concat());
        }
        let value = session.value(&key).ok().flatten().unwrap_or_default();
        if recalled == Recalled::Nowhere {
            return Interpreted::Replied([b"nowhere ", value.as_slice()].concat());
        }
        session.end_work(&key, Some((value.as_slice().into(), 1)));
        Interpreted::Replied([b"made ", value.as_slice()].concat())
    }

    /// Replies the text of all that a search for what its argument says finds,
    /// or `no index`.
    fn find(call: &Call, session: &Calling<'_, '_>) -> Interpreted {
        let query = String::from_utf8_lossy(&call.args().concat()).into_owned();
        let whole = Span::new([], End::Unbounded);
        let hits = whole.and_then(|whole| session.seek(&Seek::new(query, whole, 1)));
        Interpreted::Replied(hits.map_or_else(
            || b"no index".to_vec(),
            |hits| hits.iter().map(Hit::text).collect::<String>().into_bytes(),
        ))
    }

    /// The key that `call` counts at.
    fn counted(call: &Call) -> Vec<u8> {
        [call.area().unwrap_or_default().as_slice(), b"count"].concat()
    }

    /// Adds a vertex and replies it, or fails after all given an argument.
    fn node(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let place = session.place(&[]).unwrap();
        let labels = Vec::new();
        let answer = session.change_graph(Change::PlaceNode { place, labels });
        let Ok(Answer::Applied(Applied::Added(vertex))) = answer else {
            panic!("{answer:?}");
        };
        let bits = vertex.to_bits().to_string().into_bytes();
        if call.args().is_empty() {
            Interpreted::Replied(bits)
        } else {
            Interpreted::Failed(bits)
        }
    }

    /// Replies whether the vertex its argument names is there.
    fn there(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let vertex = vertex(call, 0);
        let found = session.read_graph(&GraphRead::Labels(vertex));
        let is_there = found.is_ok_and(|found| found.is_ok());
        Interpreted::Replied(is_there.to_string().into_bytes())
    }

    /// The vertex that argument `at` of `call` names.
    fn vertex(call: &Call, at: usize) -> GlobalVertexId {
        let bits = String::from_utf8(call.args().get(at).unwrap().clone()).unwrap();
        GlobalVertexId::from_bits(bits.parse().unwrap()).unwrap()
    }

    /// What `vertex` leads to, or that the call was stopped.
    fn follow(
        session: &mut Calling<'_, '_>,
        vertex: GlobalVertexId,
    ) -> Result<Vec<GlobalVertexId>, Interpreted> {
        let read = Neighbors::new(vertex, EdgeLabel::new(0), Direction::Outgoing);
        match session.read_graph(&GraphRead::Neighbors(read)) {
            Ok(Ok(Found::Neighbors(found))) => Ok(found),
            other => Err(Interpreted::Failed(format!("{other:?}").into_bytes())),
        }
    }

    /// `vertices` as a reply.
    fn told(vertices: &[GlobalVertexId]) -> Interpreted {
        let bits = vertices.iter().map(|vertex| vertex.to_bits().to_string());
        Interpreted::Replied(bits.collect::<Vec<_>>().join(" ").into_bytes())
    }

    /// Adds an edge and replies what its first end leads to.
    fn link(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let (from, to) = (vertex(call, 0), vertex(call, 1));
        let ends = Ends::new(from, EdgeLabel::new(0), to);
        let _answer = session.change_graph(Change::AddEdge(ends));
        follow(session, from).map_or_else(|stopped| stopped, |found| told(&found))
    }

    /// Gives each vertex its arguments name one label more than it has, and
    /// replies how many each has then.
    fn tag(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let mut counts = Vec::new();
        for at in 0..call.args().len() {
            let vertex = vertex(call, at);
            let label = NodeLabel::new(count_labels(session, vertex));
            let _answer = session.change_graph(Change::AddNodeLabel { vertex, label });
            counts.push(count_labels(session, vertex).to_string());
        }
        Interpreted::Replied(counts.join(" ").into_bytes())
    }

    /// How many labels `vertex` has, none if the call was stopped.
    fn count_labels(session: &mut Calling<'_, '_>, vertex: GlobalVertexId) -> u16 {
        let found = session.read_graph(&GraphRead::Labels(vertex));
        let Ok(Ok(Found::Labels(labels))) = found else {
            return 0;
        };
        labels.len().try_into().unwrap()
    }

    /// Adds a vertex with a label that each vertex its arguments name leads
    /// to, and replies it.
    fn join(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let near: Vec<_> = (0..call.args().len()).map(|at| vertex(call, at)).collect();
        let labels = vec![NodeLabel::new(0)];
        let answer = session
            .place(&near)
            .and_then(|place| session.change_graph(Change::PlaceNode { place, labels }));
        let Ok(Answer::Applied(Applied::Added(added))) = answer else {
            return Interpreted::Failed(format!("{answer:?}").into_bytes());
        };
        for from in near {
            let ends = Ends::new(from, EdgeLabel::new(0), added);
            let _answer = session.change_graph(Change::AddEdge(ends));
        }
        told(&[added])
    }

    /// What the edges of `from` lead to, all read at once.
    fn follow_each(
        session: &mut Calling<'_, '_>,
        from: &[GlobalVertexId],
    ) -> Result<Vec<GlobalVertexId>, Interpreted> {
        let label = EdgeLabel::new(0);
        let reads: Vec<_> = from
            .iter()
            .map(|vertex| Neighbors::new(*vertex, label, Direction::Outgoing))
            .map(GraphRead::Neighbors)
            .collect();
        let found = session.read_graph_each(&reads);
        let found = found.map_err(|unread| Interpreted::Failed(unread.to_string().into_bytes()))?;
        let mut all = Vec::new();
        for near in found {
            match near {
                Ok(Found::Neighbors(near)) => all.extend(near),
                other => return Err(Interpreted::Failed(format!("{other:?}").into_bytes())),
            }
        }
        Ok(all)
    }

    /// Replies what is two edges from the vertex its argument names.
    fn reach(call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let near = follow_each(session, &[vertex(call, 0)]);
        let far = near.and_then(|near| follow_each(session, &near));
        far.map_or_else(|stopped| stopped, |found| told(&found))
    }

    /// The request that a call of `steps` makes by `method`.
    pub(crate) fn sent(method: Method) -> Request {
        Request::new(method, "http://s/", 1)
    }

    /// What one `step` of `call` comes to, if the call ends there.
    fn step_of(
        (call, body): (&Call, &Body<'_>),
        session: &mut Calling<'_, '_>,
        step: &[u8],
    ) -> Option<Interpreted> {
        let mut words = step.split(|byte| *byte == b' ');
        let (what, name) = (words.next()?, words.next().unwrap_or_default());
        let key = [b"app/shop/", name].concat();
        let asked = match what {
            b"read" => {
                let _read = session.value(&key).ok()?;
                return None;
            }
            b"recall" => {
                let _recalled = session.recall(&key).ok()?;
                return None;
            }
            b"write" => {
                session.write(WriteBatch::new().put(key, "x"));
                return None;
            }
            b"free" => {
                let taken = session.value(&key).ok()?;
                return taken.map(|_| Interpreted::Replied(b"taken".to_vec()));
            }
            b"pay" => sent(Method::Post),
            b"tip" => sent(Method::Put),
            b"bet" => {
                let mut drawn = Vec::new();
                body.chance().encode(&mut drawn);
                Request::new(Method::Post, &format!("http://s/{drawn:x?}"), 1)
            }
            _ => sent(Method::Get),
        };
        let mut asking = Asking::new(call.answers().cloned());
        let _answer = asking.ask(asked).unwrap();
        asking
            .wanted()
            .map(|wanted| Interpreted::Failed(session.want(wanted)))
    }

    /// Replies every vertex, each with what the key beside it holds.
    fn shelve(session: &mut Calling<'_, '_>) -> Interpreted {
        let failed = |unread: Unread| Interpreted::Failed(unread.to_string().into_bytes());
        let listed = match session.list_graph(None) {
            Ok(listed) => listed.unwrap(),
            Err(unread) => return failed(unread),
        };
        let keys: Vec<_> = listed.iter().map(|vertex| beside(vertex.vgp())).collect();
        let values = match session.read_beside(&keys) {
            Ok(values) => values,
            Err(unread) => return failed(unread),
        };
        let shelved = listed.iter().zip(values).map(|(vertex, value)| {
            let value = String::from_utf8(value.unwrap_or_default()).unwrap();
            format!("{}={value}", vertex.to_bits())
        });
        Interpreted::Replied(shelved.collect::<Vec<_>>().join(" ").into_bytes())
    }

    /// A key beside the vertices of the partition `vgp`.
    pub(crate) fn beside(vgp: Vgp) -> Vec<u8> {
        [&group::beside(vgp)[..], b"R"].concat()
    }

    /// The app's name.
    pub(crate) fn shop() -> AppName {
        "shop".parse().unwrap()
    }

    /// Has this process know how to run the app, whatever its body.
    pub(crate) fn know() {
        let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Shop));
    }

    /// Keeps what the calls of this process log.
    #[derive(Debug, Default)]
    struct Logged(Mutex<Vec<(ShardId, LogEntry)>>);

    impl Scribe for Logged {
        fn log(&self, _: Place, _: &AppName, entry: LogEntry) {
            self.0.lock().push((ShardId::new(entry.shard()), entry));
        }
    }

    /// What the calls of the procedure `name` logged since this was asked last,
    /// and on which shard. What was logged before it is asked first is not kept.
    pub(crate) fn logged(name: &str) -> Vec<(ShardId, LogEntry)> {
        static LOGGED: OnceLock<Arc<Logged>> = OnceLock::new();
        let logged = LOGGED.get_or_init(|| {
            let logged = Arc::new(Logged::default());
            let scribe: Arc<dyn Scribe> = Arc::<Logged>::clone(&logged);
            oleaph_storage::log_with(Arc::downgrade(&scribe)).unwrap();
            logged
        });
        let mut kept = logged.0.lock();
        kept.extract_if(.., |(_, entry)| entry.work().asked() == name)
            .collect()
    }

    /// A call of the app's procedure `name`, which this process then knows
    /// how to run.
    pub(crate) fn call(name: &str, args: &[&str]) -> Call {
        know();
        let args = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
        Call::app(shop(), name.as_bytes().to_vec(), Vec::new(), args)
    }
}
