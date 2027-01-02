//! How a shard's leader holds keys for a call of an app that touches several
//! shards, as whoever makes the call, its coordinator, asks it to.
//!
//! The rules are those of `specs/payments/spread.qnt`.
//!
//! ```text
//! holding = number 16 bytes | footing u8 | asked
//! asked   = 0 part | 1 number | 2 | 3 | 4 | 5 command
//! grasp   = 0 places | 1 number | 2
//! ```

use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
use oleaph_logs::RequestId;
use oleaph_shard::Reading;
use oleaph_storage::{Abort, Command, Destinations, Medium, Part, Touches};
use oleaph_watches::{Footing, Holds, Patience};

use crate::remote::answering::{failed, propose, told};
use crate::remote::{ASKED, GRASPED, HOLD, Reply};

/// How long a leader has a call wait for what another holds, before whoever
/// proposed it is to ask again: shorter than they wait for an answer.
pub(in crate::remote::answering) const WAITS: Duration = Duration::from_secs(1);

/// What the coordinator of a call asks the leader of one of its shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holding {
    /// The call: its place among all calls, too.
    number: RequestId,
    footing: Footing,
    asked: Asked,
}

/// What the leader is asked about the keys of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum Asked {
    /// To hold what the call touched on the shard, and say whether that is as
    /// the call read it: a [`Grasp::Stands`], a [`Grasp::Barred`], or a
    /// [`Reply::Refused`] when it is not.
    Take(Part),
    /// To answer once another call is not in the way any more, or a moment
    /// passed: a [`Grasp::Done`].
    Outlast(RequestId),
    /// To hold what it holds for longer: a [`Grasp::Stands`].
    Renew,
    /// To have others that paid pass what it holds: a [`Grasp::Done`].
    Yield,
    /// To let go of what it holds: a [`Grasp::Done`].
    Release,
    /// To write what the call wrote, which is what
    /// [`Call::Propose`](crate::remote::Call::Propose) is answered, or a
    /// [`Grasp::Barred`] when another holds some of it.
    Write(Command),
}

/// What became of what a leader was asked to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Grasp {
    /// The keys are held, and are as the call read them. The apps of the shard
    /// may call out to these places.
    Stands(Destinations),
    /// This call is the first of those that hold some, and nothing was done.
    Barred(RequestId),
    /// It was done.
    Done,
}

/// The tags of [`Asked`].
const TAKE: u8 = 0;
const OUTLAST: u8 = 1;
const RENEW: u8 = 2;
const YIELD: u8 = 3;
const RELEASE: u8 = 4;
const WRITE: u8 = 5;

/// The tags of [`Grasp`].
const STANDS: u8 = 0;
const BARRED: u8 = 1;
const DONE: u8 = 2;

impl Holding {
    /// That the call `number`, which stands on this `footing`, `asked`.
    pub(crate) const fn new((number, footing): (RequestId, Footing), asked: Asked) -> Self {
        Self {
            number,
            footing,
            asked,
        }
    }

    /// What it has the shard write, if anything.
    pub(in crate::remote) const fn writes(&self) -> Option<&Command> {
        match &self.asked {
            Asked::Write(command) => Some(command),
            Asked::Take(_) | Asked::Outlast(_) | Asked::Renew | Asked::Yield | Asked::Release => {
                None
            }
        }
    }

    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(HOLD);
        out.extend_from_slice(&self.number.bytes());
        out.push(match self.footing {
            Footing::New => 0,
            Footing::Paid => 1,
        });
        match &self.asked {
            Asked::Take(part) => {
                out.push(TAKE);
                part.encode(out).map_err(io::Error::other)?;
            }
            Asked::Outlast(other) => {
                out.push(OUTLAST);
                out.extend_from_slice(&other.bytes());
            }
            Asked::Renew => out.push(RENEW),
            Asked::Yield => out.push(YIELD),
            Asked::Release => out.push(RELEASE),
            Asked::Write(command) => {
                out.push(WRITE);
                let encoded = command.clone().encode().map_err(io::Error::other)?;
                put_bytes(out, encoded.payload())?;
            }
        }
        Ok(())
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let number = RequestId::from_bytes(reader.read()?);
        let footing = match reader.read::<u8>()? {
            0 => Footing::New,
            1 => Footing::Paid,
            other => return Err(DecodeError::Tag(other)),
        };
        let asked = match reader.read::<u8>()? {
            TAKE => Asked::Take(Part::decode(reader)?),
            OUTLAST => Asked::Outlast(RequestId::from_bytes(reader.read()?)),
            RENEW => Asked::Renew,
            YIELD => Asked::Yield,
            RELEASE => Asked::Release,
            WRITE => Asked::Write(Command::decode(ASKED, reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new((number, footing), asked))
    }

    /// The answer of `replica`, which is to lead the shard.
    pub(in crate::remote::answering) async fn answer(self, replica: &impl Replicated) -> Reply {
        let holds = replica.watches().map(|watches| Arc::clone(watches.holds()));
        let Some(holds) = holds else {
            return match self.asked {
                Asked::Write(command) => propose(replica, command).await,
                Asked::Take(_)
                | Asked::Outlast(_)
                | Asked::Renew
                | Asked::Yield
                | Asked::Release => {
                    Reply::Failed("the replica holds no keys for a call".to_owned())
                }
            };
        };
        let call = (self.number, self.footing);
        match self.asked {
            Asked::Take(part) => take(replica, &holds, call, part).await,
            Asked::Write(command) => write(replica, &holds, call, command).await,
            Asked::Outlast(other) => {
                holds
                    .outlast(self.footing, other, Patience::of(WAITS))
                    .await;
                led(replica, |_places| Grasp::Done).await
            }
            Asked::Renew => {
                holds.renew(self.number);
                led(replica, Grasp::Stands).await
            }
            Asked::Yield => {
                holds.yields(self.number);
                led(replica, |_places| Grasp::Done).await
            }
            Asked::Release => {
                holds.release(self.number);
                led(replica, |_places| Grasp::Done).await
            }
        }
    }
}

/// What `grasp` says, given where the shard's apps may call out to, if
/// `replica` leads: another than the leader holds nothing that matters.
async fn led(replica: &impl Replicated, grasp: fn(Destinations) -> Grasp) -> Reply {
    let places = replica.read(|state| state.kv().destinations().clone());
    places
        .await
        .map_or_else(failed, |places| Reply::Grasped(grasp(places)))
}

/// Holds what `part` touches for `call`, and looks whether it stands.
async fn take(
    replica: &impl Replicated,
    holds: &Holds,
    call: (RequestId, Footing),
    part: Part,
) -> Reply {
    // Of one that touched nothing here, only the places are asked.
    if !part.transaction().is_empty() {
        let flying = match holds.take(call, &Touches::of_transaction(part.transaction())) {
            Ok(flying) => flying,
            Err(other) => return Reply::Grasped(Grasp::Barred(other)),
        };
        if !holds.settle(call.0, &flying, Patience::of(WAITS)).await {
            return Reply::Refused(Abort::Crowded);
        }
    }
    told(replica.read(|state| stood(state, &part)).await)
}

/// Whether what `part` read is in `state` as it read it, and stays so for all
/// that is prepared there.
fn stood<M: Medium>(state: Reading<'_, M>, part: &Part) -> Result<Reply, M::Error> {
    let (shard, kv) = (state.shard(), state.kv());
    if !part.fits(shard.keys()) {
        return Ok(Reply::Misrouted(shard.clone()));
    }
    Ok(match kv.stands(part)? {
        Ok(()) => Reply::Grasped(Grasp::Stands(kv.destinations().clone())),
        Err(abort) => Reply::Refused(abort),
    })
}

/// Has the log take `command`, the part that `call` wrote, unless another holds
/// some of what it touches.
async fn write(
    replica: &impl Replicated,
    holds: &Arc<Holds>,
    call: (RequestId, Footing),
    command: Command,
) -> Reply {
    let part = if let Command::Prepare(prepare) = &command {
        prepare.part()
    } else if let Command::Whole(whole) = &command {
        whole.prepare().part()
    } else {
        return Reply::Failed("a call across shards writes a part of a transaction".to_owned());
    };
    let flight = match holds.fly_unheld() {
        Some(flight) => flight,
        None => match holds.launch(call, &Touches::of_transaction(part.transaction())) {
            Ok(flight) => flight,
            Err(other) => return Reply::Grasped(Grasp::Barred(other)),
        },
    };
    let reply = propose(replica, command).await;
    drop(flight);
    reply
}

impl Grasp {
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(GRASPED);
        match self {
            Self::Stands(places) => {
                out.push(STANDS);
                places.encode(out).map_err(io::Error::other)?;
            }
            Self::Barred(other) => {
                out.push(BARRED);
                out.extend_from_slice(&other.bytes());
            }
            Self::Done => out.push(DONE),
        }
        Ok(())
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            STANDS => Destinations::decode(reader).map(Self::Stands),
            BARRED => Ok(Self::Barred(RequestId::from_bytes(reader.read()?))),
            DONE => Ok(Self::Done),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
