//! Keeps the Plot of a daemon, a program of Oleaph Daemons, in Oleaph DB.
//!
//! [Lenticel](https://github.com/wiyota/lenticel) runs it, and calls it a
//! worker.
//!
//! It is a resident program that knows nothing of crashes, such as a
//! Discord bot. Lenticel keeps in a [`PlotStore`] what another run of it needs to go
//! on: the events not handled yet, the requests the open turn sent, and what
//! the program stored. [`OleaphPlot`] is such a store. With it the program
//! outlives its node: a runner on any node that reaches the cluster claims
//! the Plot and goes on where the last one stopped.
//!
//! # The fence
//!
//! Two runners may believe that they run the same daemon, one of them cut off
//! or paused for a while. Each claim raises the Plot's generation, and every
//! write is a script that first checks the generation, on the shard, as it
//! applies. So once a claim is in the shard's log, nothing an earlier owner
//! sent applies any more, however late it arrives. A claim reads the Plot
//! after it raised the generation, so it reads all that applied before.
//!
//! # The lease
//!
//! [`OleaphLease`] tells runners on several nodes which one of them runs the
//! daemon, and when it probably died. It only chooses: a runner that lost the
//! lease without noticing is stopped by the fence. With
//! [`OleaphPlot::claimed_with`] such a runner cannot claim the Plot either: a
//! claim applies only while the shard says that its runner holds the lease.
//!
//! # The board
//!
//! A service such as Twitch sends an event once. So every runner listens to it,
//! and those that do not own the Plot leave what it misses on the
//! [`OleaphBoard`], where the owner finds it.
//!
//! # The mailbox
//!
//! Apps of the space ask something of the program with mails, which the
//! leaders of their shards bring to the [`OleaphMailbox`]. To the runner they
//! are jobs, which it hands to the program one per turn. The write that ends
//! the turn takes the job away and keeps how it ended, for the leader to tell
//! the app.
//!
//! Members of a Byzantine fault tolerant space bring none, as each may lie.
//! There a [`Fetcher`], which runs beside the runner, asks for the mails, takes
//! those the committee vouches for, and tells it how they ended.
//!
//! # The keys
//!
//! All keys of a daemon named `w` lie in one slot, which no shard splits, so
//! each change of a Plot is one command on one shard. The names are Redis
//! keys with the hash tag `{w}`:
//!
//! | Name | Rest | Holds |
//! | --- | --- | --- |
//! | `{w}:__lenticel:format` | `s` | the version of this layout |
//! | `{w}:__lenticel:gen` | `s` | the generation, in decimal |
//! | `{w}:__lenticel:pos` | `s` | how many turns ended, in decimal |
//! | `{w}:__lenticel:open` | `s` | the open turn |
//! | `{w}:__lenticel:ucur` | `s` | how far the events have arrived |
//! | `{w}:__lenticel:sess` | `s` | the session the events arrive in |
//! | `{w}:__lenticel:lease` | `s` | the number of the runner that holds the lease, in decimal |
//! | `{w}:__lenticel:birth` | `s` | when the first runner claimed the Plot |
//! | `{w}:__lenticel:secret` | `s` | the secret of a daemon that signs in nowhere |
//! | `{w}:__lenticel:inbox` | place, 8 bytes | an event that waits |
//! | `{w}:__lenticel:known` | digest of its name | until when an event may come again |
//! | `{w}:__lenticel:fx` | hash of the request | a request of the open turn |
//! | `{w}:__board:offer` | digest of its name | an event that the Plot may not have |
//! | `{w}:__board:notice` | `s` | what the runners listen to |
//! | `{w}:__mail:last` | `s` | the last place given to a job, in decimal |
//! | `{w}:__mail:wait` | place, 8 bytes | a job that waits |
//! | `{w}:__mail:at` | name of the job | its place while it waits, in decimal |
//! | `{w}:__mail:over` | name of the job | how it ended, until its app was told |
//! | `{w}:__mail:line` | line, 16 bytes | which mails of the line arrived |
//! | `{w}:kv:<key>` | as for any Redis key | what the program stored under `key` |
//! | `{w}:kv<n>:<key>` | the same | the same in database `n` of its Redis server |
//!
//! # The program's data
//!
//! [`OleaphPlot::with_redis`] serves an unmodified program as its Redis
//! server. What a turn writes is kept in the runner and joins the change that
//! ends the turn, so it is stored once however often the turn runs.
//!
//! [`PlotStore`]: lenticel_core::PlotStore

mod app;
mod area;
mod board;
mod claim;
mod mail;
mod names;
mod owned;
mod plot;
mod reached;
mod secret;
mod value;

pub use app::{Abroad, OleaphApp};
pub use board::OleaphBoard;
pub use claim::OleaphLease;
pub use mail::{Courier, Fetcher, Letter, OleaphMailbox, Outbox, Round, Running, Senders, Told};
pub use oleaph_storage::{BadDaemonName, DaemonName};
pub use plot::OleaphPlot;
pub use secret::Secret;
