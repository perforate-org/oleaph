//! The console a node reads commands from, one per line.
//!
//! Reads and writes go to the node's replica of the shard that holds the
//! key; membership changes go to every shard the node holds, the meta
//! shard among them. A split, `shards`, the space commands and
//! `in <space>` ask the meta shard's leader, found through this node's
//! replica of the meta shard, wherever it is.
//!
//! A key is a key of the default space, or of the one `in` names.
//!
//! ```text
//! put <key> <value> [in <space>]   write through this node, which must lead the key's shard
//! del <key> [in <space>]
//! get <key> [in <space>]           a linearizable read through the leader
//! split <key> [in <space>]         split the shard that holds <key> there, under an id the meta shard allocates
//! split slot <n>           split the default space's shard where Redis Cluster's slot <n> begins
//! shards                   every shard the meta shard records, with its span, epoch, space and replicas
//! space <name> cft     make a space whose shards are crash fault tolerant, on the meta shard's voters;
//!                          a bft one is made by its committee's charter
//! spaces               every space by name, with its id, assurance, durability and protection, then each pair that may mix
//! mix <name> <name>        let one transaction span a cft and a bft space: only as safe as the cft side
//! durability <name> sync   have the space's replicas sync each write before they acknowledge it (the default)
//! durability <name> interval <ms>
//!                          have a cft space's replicas sync acknowledged writes at most <ms> after:
//!                          a crash or a power loss of a quorum within it loses them
//! durability <name> leader <ms>
//!                          as interval, and the leader answers a write once its own log holds it
//! durability <name> fast   as sync, and a write that only sets or removes keys, none for a while,
//!                          takes one round trip: a superquorum of voters records it as the leader appends it
//! install <name> <app> <file>
//!                          install in a cft space the app <app> as the Wasm component <file> holds, or its new version;
//!                          each shard switches at one place in its log
//! install <name> <app> <file> leaving <n>
//!                          the same for a version that cannot write the format <n> its data is in, which is refused
//!                          otherwise: no version before can come back
//! try <name> <app> <file>  keep the Wasm component <file> holds beside the version the app runs, to be tried: a node
//!                          that serves apps at origins of their own shows it at `0<version>-<app>.<name>.<base>`,
//!                          where it reads the app's keys and writes none. The last three are kept
//! config <name> <app> <file>|none
//!                          have the setup of the app told what <file> holds, as JSON, when it is installed for the
//!                          first time: say it before `install`
//! switch <name> <app> <version>
//!                          have the app run a version of it that is kept, by the 12 digits `try` and `apps` tell
//! rollback <name> <app>    have the app run the version it ran before; again, the one before that, of the last three.
//!                          The version goes back, and what the app wrote stays as it is
//! versions <name> <app>    which versions of the app the space keeps, and what for: a line each, the one it runs first
//! uninstall <name> <app>   remove the app from the space, and every version kept of it
//! rollout <name> <app> [begin <version> [<plan>]|next|hold|resume|abort]
//!                          how the version of a cft space's app goes on that some people get first: `begin` has a
//!                          version that is kept set out by the plan, such as `5% 10m, 25% 10m, 50% 10m`, which is the
//!                          default, `next` takes the next step now, `hold` waits where it is until `resume`, and with
//!                          `abort` nobody gets it any more. Without any of them it is only told
//! history <name> <app>     which versions a cft space's app was given, the newest first: a line each, when, `live`,
//!                          `tried`, `switched`, `stopped` or a share such as `5%`, the version, and who did it: `operator`, `controller` and its
//!                          principal, or `publisher`, its number and where the version came from: the service, its
//!                          URL, the repository's number and name, the branch, tag or pull request, the commit, and
//!                          the numbers of the run and of the account that started it. The newest 100 are kept, until
//!                          the app is uninstalled
//! migrations <name> <app>  how far a cft space's app is with a change of the format of its data: the one it `writes`,
//!                          those its data may still be in, what comes `next`, and a line for each shard
//! controllers <name> [<key>…|none]
//!                          let the clients of these keys, and no others, install a cft space's apps from afar with
//!                          `oleaph apps`, remove them, and say their grants and who writes the space; `none` for no one
//!                          (the default). A bft space's are those its charter names. Without a key, who they are
//! publishers <name>        who may put versions of a cft space's apps from a CI service, without a key: a line each,
//!                          the number, the app and the publisher
//! publishers <name> add <app> github|gitlab <issuer> <repository> <owner> <workflow> <right>
//!                          let the jobs of this workflow put versions of the app: <issuer> is the service's URL, as its
//!                          tokens name it, <repository> and <owner> are numbers, and <right> is `pr` for stand-ins of
//!                          pull requests, `candidate <source>` or `live <source>`; <source> is `branch:<name>`, `tags`
//!                          or `environment:<name>`. A space in a name is written `%20`
//! publishers <name> remove <number>
//!                          let one put them no more; one also goes when its app is uninstalled
//! writers <name> apps|anyone
//!                          have only the space's apps write its keys, or anyone (the default)
//! fuel <name> <n>          let each call of a script or an app in the space that may write run at most <n> instructions
//!                          (a billion by default, ten at most); a call that runs out fails and writes nothing
//! read-fuel <name> <n>     let each that only reads run at most <n> instructions (five billion by default, ten at most)
//! memory <name> <n>MiB     let each call of an app in the space hold at most <n> MiB of memory, 1 to 512
//!                          (128 by default); a call that asks for more is refused it, and most then fail
//! http <name> <n>MiB <m>MiB
//!                          let the body of an HTTP request to an app in the space hold at most <n> MiB (2 by default),
//!                          and that of its response at most <m> (4 by default), each 1 to 32
//! outcalls <name> <place>… let the space's apps call out to these places: host, host:port or [address]:port;
//!                          an address inside a private network only when named as an address. `none` for nowhere (the default)
//! sign-ins <name> <app>…   take the word of these apps for who signed in: each the number of its space, a slash and
//!                          its name, as `7/id`. `none` for no app (the default)
//! grant <name> <app> <grant>…
//!                          let the app reach keys outside its area: read:<prefix> to read those that begin
//!                          with <prefix>, write:<prefix> to write them too; read-graph to read the space's
//!                          graph, write-graph to change it too. `none` for nothing (the default).
//!                          A procedure declares the keys it reaches; the app's HTTP handler reaches them all
//! limit <name> <app> stores <bytes> burns <fuel>
//!                          let the app's area store at most <bytes> on all the space's shards together, and its
//!                          calls burn at most <fuel> a day (UTC), either `none` for no limit; an app that stores more
//!                          has its calls that write refused, one that burned more all its calls until the next day.
//!                          `limit <name> <app> none` for no limits (the default)
//! pause <name> <app> [<METHOD>] [<path>] for <time>
//!                          have nobody ask the app for this until so long from now, such as `30m`, `2h` or `7d`,
//!                          and 30 days at most: a path as in the app's own limits (`/login`, `/users/:id`,
//!                          `/admin/*`), after a method if only that one counts, or everything. Its timers and what
//!                          other apps ask of it go on. Said again, it lasts from then on
//! unpause <name> <app> [<METHOD>] [<path>]
//!                          let it be asked for this again, or for everything
//! pauses <name> <app>      what nobody may ask the app for, and until when
//! reads <name> <app> agreed|one-node
//!                          have enough members of a bft space's committees that one at least is honest agree on what each
//!                          call of the app that only reads replies (the default), or have the node that is asked run
//!                          it alone, which is faster, but a fault of that node then goes unnoticed
//! sizes <name> body <bytes> code <bytes> functions <n> globals <n>
//!                          let an app's version in the space hold at most <bytes> in all, and each module it holds
//!                          at most <bytes> of code, <n> functions and <n> globals, up to
//!                          body 104857600 code 104857600 functions 1000000 globals 20000. `sizes <name> default`
//!                          for body 67108864 code 33554432 functions 50000 globals 1000 (the default)
//! searchable <name> text|reranked|judged|none
//!                          have the space's replicas index the text of its values for search, or not (the default);
//!                          `reranked` and `judged` also say how a search ranks unless it says so itself
//! changes <name> kept|none  have the space's replicas keep what each write changes, for a day or 1 GiB on each, for
//!                          `oleaph changes` to read, or not (the default)
//! search <name> <query…>  the passages of the space that best match the query, as this node indexed them, or the
//!                          shards' leaders did unless it holds them all
//! gql <name> <statement…>  what the space's graph answers to the statement, in JSON: this is how an operator makes the
//!                          indexes of an app's queries, as with `CREATE INDEX ages FOR (n:Person) ON (n.age)`
//! statements <name> [<option>…]  how often each statement was asked of the space, on every node, and how long it took, with
//!                          the options of `oleaph statements`; `--values 30m` notes the values of those that are logged
//! apps                     every space with who writes it, the fuel and the memory of a call, the bodies of its requests and responses, where its apps call out to,
//!                          what its replicas index, and its apps with the digests of their versions, those they ran `before` and those `tried`, their grants,
//!                          the fuel they burned and the bytes their areas store, as the shards' leaders last reported,
//!                          their limits and what curbs them: `full` or `exhausted`
//! logs <name> <app> [<option>…]
//!                          what the last calls of the app printed and came to, on every node, with the options of
//!                          `oleaph logs` but `--follow`; for the app `@database`, the statements that were slow or failed
//! logs @node [<option>…]   what happened to the nodes, as each noted it: leaders that changed, members that came and went,
//!                          disks that filled up or were slow, clocks that went apart, with the same options
//! errors <name> <app>      the requests that the app failed to answer on this node's replicas since the node started, by
//!                          kind, the last first: how often, when, for which path, and what the app printed. Whoever
//!                          asked for the page is told no such thing. Another node tells of what it ran itself
//! pages <name> <app>       of the requests this node had for pages of the app that one kept may answer, how many were; and how
//!                          long the app took to draw each kind of page, as its handler names it in `oleaph-route`
//! protection <name> checksummed
//!                          have a cft space's replicas checksum each entry of their logs (the default)
//! protection <name> signed have them also chain the entries and sign each synced batch with the node's key,
//!                          so that a change to a log on disk is found when it is opened
//! operator [<key>]         hand the region to <key>, or claim it for this node's caller key
//! move <name> <start>..[<end>] to memory|pages
//!                          keep a cft space's span of keys in that medium; the operator's node signs it
//! move <name> <start>..[<end>] into <name>
//!                          move a cft space's span of keys into a bft space
//! move <name> <start>..[<end>] flush <name> [whole] [carry|evict] [every <ms>|above <bytes>]
//!                          write a cft space's span of keys into another cft space, now and then
//! flush <serial>           run a round of a flush now
//! stop <serial>            stop a flush, or a move only ordered
//! moves                    the region's operator, and every move with how far it got
//! rooms                    the nodes that keep pieces of large objects: how much room each offers, where it stands
//!                          and how many of the seats it has, after the code and how many layouts there have been
//! dismiss <id>             have a keeper that is gone for good keep nothing any more, so that others take its seats;
//!                          one that still runs is one again once it starts again with `--room`
//! load                     reads, writes and bytes a second, and where each shard would split evenly
//! senders                  the addresses that asked this node for more than 100 things a second, or failed to
//!                          prove who they are more than once a second: how often, and when. Nobody is stopped
//! status                   role, term, leader and log positions, by shard
//! members                  voters and learners with their peers, by shard
//! add <id> <addr> <key>    take a node in: a learner of every shard, or once the meta shard has
//!                          three voters of that alone, and the shards spread to it by themselves
//! promote <id>             make a learner that caught up a voter in every shard
//! drain <id>               have other nodes take over the shards of a node, or say which it still holds
//! undrain <id>             let a node hold shards again
//! remove <id>              take a node out of every shard, once it is drained if there are more than three
//! level                    which level the shards of the cft spaces are on and what is next, which one each node
//!                          knows, and whether it may stop now while every shard goes on
//! level raise|settle|lower have them try the next level now, keep it for good, or go back to the one before
//! level hold|resume        have the level stay until told otherwise, or go up by itself again
//! committees               the epoch, level and committee of each BFT shard this node holds a replica of,
//!                          with the newest level that each member said it knows
//! renew <id>               have the members of BFT shard <id> post the keys they vote with in the epoch after;
//!                          prints a proposal under those posted so far, to put the operators in
//! endorse <proposal>       sign the committee change the file proposes; prints a line to add to it
//! change <proposal>        submit the change with the endorsements the file holds
//! terms                    the terms each BFT shard this node holds decides transactions across shards on
//! vouchers                 the lines that make each BFT shard this node holds a peer in another's amendment
//! consent <amendment>      sign the amendment to a shard's terms the file names; prints a line to add to it
//! amend <amendment>        submit the amendment with the endorsements the file holds
//! list <id>                offer shard <id>, whose terms follow a registry, proofs of what the registry lists for it,
//!                          from this node's replica of the registry
//! vouch <registration>     sign the registration the file names, as a member or an operator; prints the lines to add to it
//! register <registration>  submit the registration to the registry, with the signatures the file holds
//! convey <id> <id> <start>..[<end>] until <ms>|within <ms>
//!                          consent, as the member this node is of either BFT shard, to the first handing the span of
//!                          keys over to the second by the moment, in milliseconds since 1970 or from now; prints the
//!                          moment for the other members to name. What a quorum of both consent to, the registry they
//!                          follow opens
//! convey <id> <id> slots <n>..<n> until <ms>|within <ms>
//!                          the same for the keys and partitions of the slots from the first to before the last
//! carry <name> <id>        carry the handover the registry holds open for BFT shard <id> of a space, as this
//!                          node's caller
//! registry <id>            every shard the registry that shard <id> keeps records, with its epoch, domain and members, each with where it listens
//! tenants <id>, tenant <id> …
//!                          the spaces that share shards, as the directory shard <id> keeps lists them, and what
//!                          to ask of that: see [`Asking`]
//! collect                  forget the decisions on transactions across shards long past their deadline
//! reap                     remove the expired values among the first keys of each shard this node leads
//! backup <dir>             write every CFT shard of the cluster, and its large objects, to <dir> on this node, which
//!                          must not exist; see `run --restore`
//! quit
//! ```
//!
//! See [`crate::chores::balance::space`] for how the operator moves keys, [`crate::charter::proposal`] for how a BFT shard's committee
//! changes, [`crate::charter::amendment`] for how its terms do, and
//! [`crate::charter::registration`] for how the global registry learns of both.
//!
//! The node that leads the meta shard also collects on its own, every
//! [`sweep::EVERY`](crate::chores::sweep::EVERY), and every node splits the shards
//! it leads once they pass their ceiling, every
//! [`split::EVERY`](crate::chores::balance::split::EVERY).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_bft::Tenure;
use oleaph_client::Collected;
use oleaph_consensus::{Members, NodeId, Peer, Replicated as _};
use oleaph_crypto::SigningKey;
use oleaph_doors::senders::Senders;
use oleaph_http::Views;
use oleaph_levels::Release;
use oleaph_meta::global::Found;
use oleaph_meta::{
    Announcement, Assurance, Controllers, Controlling, Durability, Keeping, Meta, MetaError, Mix,
    Mixing, Protecting, Protection, Reported, Space, SpaceName,
};
use oleaph_net::{BftReplica, Quic, Replica, Store};
use oleaph_objects::Depot;
use oleaph_raft::Backup;
use oleaph_raft::Busy;
use oleaph_shard::{ShardId, ShardMap, SpaceId};
use oleaph_storage::WriteBatch;
use oleaph_storage::group::Slot;

use crate::Net;
use crate::args::installation::Inquiry;
use crate::args::{addr, key};
use crate::charter::amendment::{AmendmentFile, peer_lines};
use crate::charter::bodies::{self, Asked, CHUNKS, Source};
use crate::charter::directory::Asking;
use crate::charter::past::restore::Unrestored;
use crate::charter::proposal::{self, Proposal};
use crate::charter::registries::{listening, register, registry, replacements, turns, vouch};
use crate::charter::votes::Credentials;
use crate::chores::Chore;
use crate::chores::balance::fare::Witness;
use crate::chores::balance::space::{self, Region};
use crate::chores::committees::convey::Wanted;
use crate::chores::committees::follow;
use crate::chores::index::{self, Indexes};
use crate::chores::install::asked::{self, Operated};
use crate::chores::report;
use crate::client::gql::Ask;
use crate::client::watch::{Happenings, Watch};
use holding::{Holder, held, meta};
use oleaph_charter::Charter;
use oleaph_join::Anchors;

pub use crate::charter::Committees;

pub mod commands;
mod elsewhere;
mod gather;
mod holding;
mod levels;
mod nodes;
mod senders;

use self::levels::Turn;

/// A key the console names: the key, and the space it is a key of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    space: SpaceName,
    key: String,
}

impl Key {
    /// `key` of the space called `space`.
    #[must_use]
    pub const fn new(space: SpaceName, key: String) -> Self {
        Self { space, key }
    }

    /// Reads `key`, then `in <space>` or nothing for the default
    /// space.
    fn parse(key: &str, rest: &[&str]) -> Option<Self> {
        let space = match rest {
            [] => SpaceName::default_name(),
            ["in", name] => name.parse().ok()?,
            _ => return None,
        };
        Some(Self::new(space, key.to_owned()))
    }
}

/// One console command.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    /// Writes a value.
    Put {
        /// The key.
        key: Key,
        /// The value.
        value: String,
    },
    /// Deletes a key.
    Delete(Key),
    /// Reads a key.
    Get(Key),
    /// Splits the shard that holds a key there.
    Split(Key),
    /// Splits the default space's shard where a slot of Redis
    /// Cluster's begins.
    SplitSlot(Slot),
    /// Lists the shards the registry records.
    Shards,
    /// Makes a space.
    Space(SpaceName, Assurance),
    /// Lists the spaces the registry records.
    Spaces,
    /// Lists where each node serves Redis clients, as the meta shard
    /// records it.
    Gateways,
    /// List the keepers of chunks, and what each keeps.
    Rooms,
    /// Have a node keep no pieces of chunks any more.
    Dismiss(NodeId),
    /// Lets one transaction span two spaces of different assurances.
    Mix(SpaceName, SpaceName),
    /// Has a space's replicas keep its writes as durably as this.
    Durability(SpaceName, Durability),
    /// Has a space's replicas protect their logs as this says.
    Protection(SpaceName, Protection),
    /// Changes what a space's apps are and may do, or asks which versions an
    /// app was given, how one goes on, or who publishes them.
    Inquire(SpaceName, Inquiry),
    /// Has these control a space.
    Control(SpaceName, Controllers),
    /// Shows who controls a space.
    Controllers(SpaceName),
    /// Lists the apps of each space, and who may write it.
    Apps,
    /// Shows how an app answered requests on this node.
    Watch(Watch, SpaceName),
    /// Shows what happened to the nodes.
    Happened(Happenings),
    /// Searches the passages this node indexed in a space.
    Search(SpaceName, String),
    /// Asks a space for its data, or which statements were asked.
    Ask(SpaceName, Ask),
    /// Hands the region over, moves a span of its keys, or shows its
    /// moves, signed by this node's caller as the region's operator.
    Region(Region),
    /// Shows how busy each shard is here, and where it would split so
    /// that its requests fall evenly on both sides.
    Load,
    /// Shows who asks for more than most do, or fails to prove who it is.
    Senders,
    /// Shows where each replica stands.
    Status,
    /// Shows the membership.
    Members,
    /// Adds a learner.
    Add(NodeId, Peer),
    /// Promotes a learner.
    Promote(NodeId),
    /// Has the leader of a shard on this node hand its lead to a voter.
    Lead(ShardId, NodeId),
    /// Has this node's replica of a shard go on without what its disk lost.
    Forfeit(ShardId),
    /// Has others take over the shards of a node.
    Drain(NodeId),
    /// Lets a node hold shards again.
    Undrain(NodeId),
    /// Removes a node.
    Remove(NodeId),
    /// Shows the level of the CFT shards and which nodes may stop now, or has
    /// it go up, go back or stay.
    Level(Turn),
    /// Shows the epoch and committee of each BFT shard.
    Committees,
    /// Shows, for each member of each BFT shard, how many of its own last
    /// turns to lead it missed, of how many it had.
    Turns,
    /// Shows, for each BFT shard, the members to replace by what the
    /// registry this node keeps a replica of requires, and the standby
    /// node to seat in each one's place.
    Replacements(ShardId),
    /// Endorses, through a BFT shard's blocks, the replacement of a member
    /// that clearly stopped, as the node does on its own now and then.
    Replace(ShardId),
    /// Endorses, through a BFT shard's blocks, a split of the shard once
    /// it grew past the ceiling the registry sets, as the node does on
    /// its own now and then.
    Divide(ShardId),
    /// Consents, through the blocks of the BFT shards this node is a
    /// member of, to a handover of keys between two of them.
    Convey(Wanted),
    /// Carries the keys of the handover a registry holds open for a BFT
    /// shard of the space of a name.
    Carry(SpaceName, ShardId),
    /// Has the members of a BFT shard's committee post the keys they vote
    /// with in the epoch after, and shows a proposal under them.
    Renew(ShardId),
    /// Endorses the committee change a proposal file names.
    Endorse(PathBuf),
    /// Submits the committee change a proposal file names, with its
    /// endorsements.
    Change(PathBuf),
    /// Shows the terms of each BFT shard.
    Terms,
    /// Shows the lines that make each BFT shard a peer.
    Vouchers,
    /// Consents to the amendment an amendment file names.
    Consent(PathBuf),
    /// Submits the amendment an amendment file names, with its
    /// endorsements.
    Amend(PathBuf),
    /// Offers a shard proofs of what the registry it follows lists.
    List(ShardId),
    /// Signs the registration a registration file names.
    Vouch(PathBuf),
    /// Submits the registration a registration file names, with its
    /// signatures, to the registry.
    Register(PathBuf),
    /// Shows every shard a registry records.
    Registry(ShardId),
    /// Asks a directory of the spaces that share shards.
    Tenants(Asking),
    /// Finds where the space of a name lives, in the registry a
    /// charter file charters, as a client does.
    Find(PathBuf, SpaceName),
    /// Forgets old decisions on transactions across shards.
    Collect,
    /// Removes the expired values among the first keys of each shard this
    /// node leads.
    Reap,
    /// Answers once the node's next round of a chore is done.
    After(Chore),
    /// Backs up every shard the node holds to a new directory.
    Backup(PathBuf),
    /// Stops the node.
    Quit,
}

/// What came of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reply {
    /// Show this and read the next line.
    Show(String),
    /// Show nothing yet: answer once the node's next round of this
    /// chore is done.
    After(Chore),
    /// Stop.
    Quit,
}

const HELP: &str = "commands: put <k> <v> | del <k> | get <k> | split <k>, each [in <space>] | split slot <n> \
                    | shards | space <name> cft | spaces | gateways | rooms | dismiss <id> | mix <name> <name> \
                    | durability <name> sync|interval <ms>|leader <ms>|fast \
                    | protection <name> checksummed|signed \
                    | install <name> <app> <file> | try <name> <app> <file> | config <name> <app> <file>|none | switch <name> <app> <version> | rollback <name> <app> | versions <name> <app> | uninstall <name> <app> | rollout <name> <app> [begin <version> [<plan>]|next|hold|resume|abort] | history <name> <app> | migrations <name> <app> | controllers <name> [<key>…|none] | publishers <name> [add <app> <publisher>|remove <number>] | writers <name> apps|anyone | fuel <name> <n> | read-fuel <name> <n> | memory <name> <n>MiB | http <name> <n>MiB <m>MiB | outcalls <name> <place>…|none | sign-ins <name> <app>…|none | grant <name> <app> <grant>…|none | limit <name> <app> stores <bytes>|none burns <fuel>|none | pause <name> <app> [<METHOD>] [<path>] for <time> | unpause <name> <app> [<METHOD>] [<path>] | pauses <name> <app> \
                    | sizes <name> body <bytes> code <bytes> functions <n> globals <n>|default \
                    | searchable <name> text|reranked|judged|none | changes <name> kept|none | search <name> <query…> | gql <name> <statement…> | statements <name> [<option>…] | apps | logs <name> <app> [<option>…] | logs @node [<option>…] | errors <name> <app> | pages <name> <app> \
                    | operator [<key>] | move <name> <start>..[<end>] to <medium>|into <name>|flush <flow> \
                    | flush <serial> | stop <serial> | moves \
                    | load | senders | status | members | add <id> <addr> <key> | promote <id> | lead <shard> <id> | forfeit <shard> \
                    | drain <id> | undrain <id> | remove <id> | level [raise|settle|lower|hold|resume] | committees | turns | replacements <id> | replace <id> | divide <id> | convey <id> <id> <start>..[<end>]|slots <n>..<n> until|within <ms> | carry <name> <id> | renew <id> | endorse <proposal> | change <proposal> \
                    | terms | vouchers | consent <amendment> | amend <amendment> | list <id> \
                    | vouch <registration> | register <registration> | registry <id> \
                    | find <charter> <name> | tenants <id> \
                    | tenant <id> shards|share <id> [like <id>]|stand <id>|open <name>|move <n> <id>|reserve <n> <id> [like <id>]|empty <id>|remove <id>|erase <n> \
                    | collect | reap | backup <dir> \
                    | after beat|keep|reap|sweep|check|follow|endorse|errand|index|record|send|archive | quit";

impl Command {
    /// Reads one line; `None` when it is not a command.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let command = match words.as_slice() {
            ["put", key, value, rest @ ..] => Self::Put {
                key: Key::parse(key, rest)?,
                value: (*value).to_owned(),
            },
            ["del", key, rest @ ..] => Self::Delete(Key::parse(key, rest)?),
            ["get", key, rest @ ..] => Self::Get(Key::parse(key, rest)?),
            ["split", "slot", number] => Self::SplitSlot(Slot::new(number.parse().ok()?)?),
            ["split", at, rest @ ..] => Self::Split(Key::parse(at, rest)?),
            ["shards"] => Self::Shards,
            ["space", name, assurance] => Self::Space(name.parse().ok()?, assurance.parse().ok()?),
            ["spaces"] => Self::Spaces,
            ["gateways"] => Self::Gateways,
            ["rooms"] => Self::Rooms,
            ["dismiss", id] => Self::Dismiss(id.parse().ok()?),
            ["mix", one, other] => Self::Mix(one.parse().ok()?, other.parse().ok()?),
            ["durability", name, rest @ ..] => {
                Self::Durability(name.parse().ok()?, rest.join(" ").parse().ok()?)
            }
            ["protection", name, protection] => {
                Self::Protection(name.parse().ok()?, protection.parse().ok()?)
            }
            ["apps"] => Self::Apps,
            ["logs", "@node", rest @ ..] => Self::Happened(Happenings::parse(rest)?),
            [word @ ("logs" | "errors" | "pages"), name, app, rest @ ..] => {
                Self::Watch(Watch::parse(word, app, rest)?, name.parse().ok()?)
            }
            ["search", name, query @ ..] if !query.is_empty() => {
                Self::Search(name.parse().ok()?, query.join(" "))
            }
            ["gql" | "statements", name, ..] => Self::Ask(name.parse().ok()?, Ask::parse(line)?),
            ["operator" | "move" | "flush" | "stop" | "moves", ..] => {
                Self::Region(Region::parse(&words)?)
            }
            ["load"] => Self::Load,
            ["senders"] => Self::Senders,
            ["status"] => Self::Status,
            ["members"] => Self::Members,
            ["add", id, at, public] => {
                Self::Add(id.parse().ok()?, Peer::new(addr(at)?, key(public)?))
            }
            ["promote", id] => Self::Promote(id.parse().ok()?),
            ["lead", shard, id] => Self::Lead(ShardId::new(shard.parse().ok()?), id.parse().ok()?),
            ["forfeit", shard] => Self::Forfeit(ShardId::new(shard.parse().ok()?)),
            ["drain", id] => Self::Drain(id.parse().ok()?),
            ["undrain", id] => Self::Undrain(id.parse().ok()?),
            ["remove", id] => Self::Remove(id.parse().ok()?),
            ["level", words @ ..] => Self::Level(Turn::parse(words)?),
            ["committees"] => Self::Committees,
            ["turns"] => Self::Turns,
            ["replacements", id] => Self::Replacements(ShardId::new(id.parse().ok()?)),
            ["replace", id] => Self::Replace(ShardId::new(id.parse().ok()?)),
            ["divide", id] => Self::Divide(ShardId::new(id.parse().ok()?)),
            ["convey", words @ ..] => Self::Convey(Wanted::read(words)?),
            ["carry", name, id] => Self::Carry(name.parse().ok()?, ShardId::new(id.parse().ok()?)),
            ["renew", id] => Self::Renew(ShardId::new(id.parse().ok()?)),
            ["endorse", file] => Self::Endorse(PathBuf::from(file)),
            ["change", file] => Self::Change(PathBuf::from(file)),
            ["terms"] => Self::Terms,
            ["vouchers"] => Self::Vouchers,
            ["consent", file] => Self::Consent(PathBuf::from(file)),
            ["amend", file] => Self::Amend(PathBuf::from(file)),
            ["list", id] => Self::List(ShardId::new(id.parse().ok()?)),
            ["vouch", file] => Self::Vouch(PathBuf::from(file)),
            ["register", file] => Self::Register(PathBuf::from(file)),
            ["registry", id] => Self::Registry(ShardId::new(id.parse().ok()?)),
            [verb @ ("tenants" | "tenant"), words @ ..] => {
                Self::Tenants(Asking::read(verb, words)?)
            }
            ["find", file, name] => Self::Find(PathBuf::from(file), name.parse().ok()?),
            ["collect"] => Self::Collect,
            ["reap"] => Self::Reap,
            ["backup", dir] => Self::Backup(PathBuf::from(dir)),
            ["after", chore] => Self::After(chore.parse().ok()?),
            ["quit"] => Self::Quit,
            ["controllers", name] => Self::Controllers(name.parse().ok()?),
            ["controllers", name, keys @ ..] => {
                Self::Control(name.parse().ok()?, keys.join(" ").parse().ok()?)
            }
            [verb, name, words @ ..] => {
                Self::Inquire(name.parse().ok()?, Inquiry::parse(verb, words)?)
            }
            _ => return None,
        };
        Some(command)
    }
}

/// Runs one line against `store` and `committees`, asking other nodes
/// through `ask`, as clients that start from `anchors`, for the node of
/// `credentials`.
pub async fn execute(
    (store, witness, indexes, views): (&Store, &Witness, &Indexes, &Views),
    committees: &Committees,
    (ask, anchors): (&Quic, &Anchors),
    credentials: &Credentials,
    line: &str,
) -> Reply {
    let Some(command) = Command::parse(line) else {
        return Reply::Show(HELP.to_owned());
    };
    let net = (store, ask, anchors);
    let caller = credentials.caller();
    let shown = match command {
        Command::Put { key, value } => {
            let batch = WriteBatch::new().put(key.key.clone(), value);
            write(net, &key, batch).await
        }
        Command::Delete(key) => {
            let batch = WriteBatch::new().delete(key.key.clone());
            write(net, &key, batch).await
        }
        Command::Get(key) => match holder(store, ask, &key.space, key.key.as_bytes()).await {
            Ok(Holder::Here(replica)) => get(&replica, &key.key).await,
            Ok(Holder::Elsewhere(space)) => elsewhere::get(net, space, &key.key).await,
            Err(error) => error,
        },
        Command::Split(at) => split(store, ask, &at).await,
        Command::SplitSlot(slot) => split_slot(store, ask, slot).await,
        Command::Shards => shards(store, ask).await,
        Command::Space(name, assurance) => {
            meta_elected(store).await;
            match Box::pin(space::create(&store.inbox(), ask, &name, assurance)).await {
                Ok(shard) => format!("ok: {name} starts as {shard}"),
                Err(error) => format!("error: {error}"),
            }
        }
        Command::Spaces => spaces(store, ask).await,
        Command::Gateways => gateways(store, ask).await,
        Command::Rooms => keepers(store, ask).await,
        Command::Dismiss(id) => dismiss(store, ask, id).await,
        Command::Mix(one, other) => mix(store, ask, one, other).await,
        Command::Durability(name, durability) => keep(store, ask, name, durability).await,
        Command::Protection(name, protection) => protect(store, ask, name, protection).await,
        Command::Inquire(name, inquiry) => inquire(store, ask, name, inquiry).await,
        Command::Control(name, controllers) => control(store, ask, name, controllers).await,
        Command::Controllers(name) => controllers(store, ask, name).await,
        Command::Apps => apps(store, ask).await,
        Command::Watch(watch, name) => Box::pin(watch.show((net, committees), views, &name)).await,
        Command::Happened(asked) => Box::pin(asked.show(net)).await,
        Command::Search(name, query) => search(net, indexes, &name, &query).await,
        Command::Ask(name, asked) => Box::pin(asked.answer(net, name)).await,
        Command::Region(region) => match meta(store).await {
            Some(meta) => Box::pin(region.run(&Meta::new(&meta, ask), caller, net)).await,
            None => no_meta(),
        },
        Command::Load => by_shard(store, |replica| busy(&replica.busy())),
        Command::Senders => senders::list(Senders::here()),
        Command::Status => standing(store),
        Command::Members => by_shard(store, |replica| members(&replica.members())),
        Command::Add(id, peer) => nodes::add(store, ask, id, &peer).await,
        Command::Promote(id) => nodes::promote(store, ask, id).await,
        Command::Lead(shard, to) => lead(store, shard, to).await,
        Command::Forfeit(shard) => forfeit(store, shard),
        Command::Drain(id) => nodes::drain(store, ask, id).await,
        Command::Undrain(id) => nodes::undrain(store, ask, id).await,
        Command::Remove(id) => nodes::remove(store, ask, id).await,
        Command::Level(turn) => Box::pin(turn.run((store, ask, witness))).await,
        Command::Committees => each_committee(committees, seated),
        Command::Turns => turns(committees),
        Command::Replacements(registry) => replacements(committees, registry).await,
        Command::Replace(shard) => replace(net, committees, shard).await,
        Command::Divide(shard) => divide(net, committees, shard).await,
        Command::Convey(wanted) => convey(net, committees, &wanted).await,
        Command::Carry(name, shard) => carry((net, committees), caller, (&name, shard)).await,
        Command::Renew(shard) => renew(committees, shard).await,
        Command::Endorse(file) => endorse(committees, &file),
        Command::Change(file) => change(committees, &file).await,
        Command::Terms => each_committee(committees, |shard, replica| {
            format!("{shard} terms {}", replica.terms())
        }),
        Command::Vouchers => each_committee(committees, |shard, replica| {
            peer_lines((shard, replica.shard().space()), &replica.vouchers())
        }),
        Command::Consent(file) => consent(committees, &file),
        Command::Amend(file) => amend(committees, &file).await,
        Command::List(shard) => list(net, committees, shard).await,
        Command::Vouch(file) => vouch(committees, credentials, &file),
        Command::Register(file) => register(committees, &file).await,
        Command::Registry(shard) => registry(committees, shard).await,
        Command::Tenants(asking) => asking.run(net, committees).await,
        Command::Find(file, name) => find(net, &file, &name).await,
        Command::Collect => match crate::chores::sweep::collect(store, ask, anchors).await {
            Collected::Forgotten => "ok: forgotten".to_owned(),
            Collected::Unfinished | _ => "error: a shard did not answer; try again".to_owned(),
        },
        Command::Reap => reap(store).await,
        Command::Backup(dir) => back_up(store, committees, (ask, anchors), &dir).await,
        Command::After(chore) => return Reply::After(chore),
        Command::Quit => return Reply::Quit,
    };
    Reply::Show(shown)
}

/// The committee that this node has `replica` of `shard` in, with where its
/// level goes.
fn seated(shard: ShardId, replica: &BftReplica) -> String {
    let mute = replica.mute().map(|why| format!(", without a vote: {why}"));
    let (epoch, mute) = (replica.epoch(), mute.unwrap_or_default());
    let level = replica.terms().heading();
    let seats = seats(&replica.members(), |member| replica.runs(member));
    format!("{shard} {epoch}, {level}{mute}{seats}")
}

/// Does what `inquiry` asks of the apps of `space`, and tells what came of it.
async fn inquire(store: &Store, ask: &Quic, space: SpaceName, inquiry: Inquiry) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    let apps = Operated::new(Meta::new(&meta, ask), space);
    let told = apps.inquire(inquiry).await;
    told.unwrap_or_else(|error| format!("error: {error}"))
}

/// Lists the installed apps.
async fn apps(store: &Store, ask: &Quic) -> String {
    match meta(store).await {
        Some(meta) => asked::apps(&Meta::new(&meta, ask)).await,
        None => no_meta(),
    }
}

/// Removes the expired values among the first keys of each shard this node
/// leads.
async fn reap(store: &Store) -> String {
    let reaped = crate::chores::reap::Reaping::default().next(store).await;
    format!("ok: reaped {reaped}")
}

/// Writes every CFT shard of the cluster to `dir`, with the large objects
/// they name.
async fn back_up(
    store: &Store,
    committees: &Committees,
    (quic, anchors): (&Quic, &Anchors),
    dir: &Path,
) -> String {
    let backup = match Box::pin(gather::whole(store, quic)).await {
        Ok(backup) => backup,
        Err(error) => return format!("error: {error}"),
    };
    let source = Asked::through(crate::client((store, quic, anchors)));
    match Box::pin(written(&backup, &source, dir)).await {
        Ok(written) => format!("ok: {written}{}", unwritten(committees)),
        Err(error) => format!("error: {error}"),
    }
}

/// Writes `backup` to `dir`, and beside them the chunks that
/// the objects they name lie in, from `source`: what it wrote, in words.
async fn written(
    backup: &Backup,
    source: &(impl Source + Sync),
    dir: &Path,
) -> Result<String, Unrestored> {
    let writing = backup.writing(dir)?;
    let depot = Depot::open(writing.path().join(CHUNKS))?;
    let gathered = bodies::gathered(backup, source, &depot).await;
    let lost = gathered.map_err(|(space, error)| Unrestored::Bodies(space, error))?;
    writing.finish()?;
    let written = format!("{} shards in {}", backup.shards().count(), dir.display());
    Ok(match lost {
        0 => written,
        lost => format!("{written}, but for {lost} chunks of large objects, which no node keeps"),
    })
}

/// What a backup does not hold of `committees`, in words.
fn unwritten(committees: &Committees) -> String {
    match committees.len() {
        0 => String::new(),
        shards => format!("; its {shards} BFT shards are not in it, but `--archive` records them"),
    }
}

/// The proposal in `file`, and this node's replica of its shard.
fn proposed(committees: &Committees, file: &Path) -> Result<(Proposal, Arc<BftReplica>), String> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| format!("error: {}: {error}", file.display()))?;
    let proposal =
        Proposal::parse(&text).map_err(|error| format!("error: {}: {error}", file.display()))?;
    let replica = committees
        .get(&proposal.shard())
        .ok_or_else(|| format!("error: no replica of {} here", proposal.shard()))?;
    Ok((proposal, Arc::clone(replica)))
}

/// Has the members of `shard` post the keys they vote with in the epoch
/// after, this node first, and the proposal that hands the shard on to the
/// same members under those posted so far.
async fn renew(committees: &Committees, shard: ShardId) -> String {
    let Some(replica) = committees.get(&shard) else {
        return format!("error: no replica of {shard} here");
    };
    if let Err(error) = replica.renew(Tenure::Next).await {
        return format!("error: {error}");
    }
    proposal::renewing(replica).unwrap_or_else(|| "error: two members share a key".to_owned())
}

/// This node's endorsement of the change proposed in `file`, as the line
/// to add to it.
fn endorse(committees: &Committees, file: &Path) -> String {
    match proposed(committees, file) {
        Ok((proposal, replica)) => proposal
            .endorse(&replica)
            .unwrap_or_else(|rejection| format!("error: {rejection}")),
        Err(error) => error,
    }
}

/// Submits the change proposed in `file`, and waits until the committee
/// decides it.
async fn change(committees: &Committees, file: &Path) -> String {
    match proposed(committees, file) {
        Ok((proposal, replica)) => {
            let shard = proposal.shard();
            match replica.change(proposal.certificate()).await {
                Ok(epoch) => format!("ok: {shard} goes on in {epoch}"),
                Err(error) => format!("error: {error}"),
            }
        }
        Err(error) => error,
    }
}

/// The amendment in `file`, and this node's replica of its shard.
fn amending(
    committees: &Committees,
    file: &Path,
) -> Result<(AmendmentFile, Arc<BftReplica>), String> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| format!("error: {}: {error}", file.display()))?;
    let amendment = AmendmentFile::parse(&text)
        .map_err(|error| format!("error: {}: {error}", file.display()))?;
    let replica = committees
        .get(&amendment.shard())
        .ok_or_else(|| format!("error: no replica of {} here", amendment.shard()))?;
    Ok((amendment, Arc::clone(replica)))
}

/// This node's consent to the amendment in `file`, as the line to add to
/// it.
fn consent(committees: &Committees, file: &Path) -> String {
    match amending(committees, file) {
        Ok((amendment, replica)) => amendment
            .consent(&replica)
            .unwrap_or_else(|rejection| format!("error: {rejection}")),
        Err(error) => error,
    }
}

/// Submits the amendment in `file`, and waits until the committee decides
/// it.
async fn amend(committees: &Committees, file: &Path) -> String {
    match amending(committees, file) {
        Ok((amendment, replica)) => {
            let shard = amendment.shard();
            match replica.amend(amendment.certificate()).await {
                Ok(serial) => format!("ok: {shard} is on terms {serial}"),
                Err(error) => format!("error: {error}"),
            }
        }
        Err(error) => error,
    }
}

/// Where the space `name` lives, as a client that starts from the
/// registry the charter in `file` charters finds it, asking through
/// `net` the nodes it knows of and the registry's members.
async fn find(net: Net<'_>, file: &Path, name: &SpaceName) -> String {
    let charter = match Charter::read(file) {
        Ok(charter) => charter,
        Err(error) => return format!("error: {error}"),
    };
    let client = crate::client(net).finding(charter.shard(), charter.standing());
    match client.find(name).await {
        None => format!("error: no member of {} answered", charter.shard()),
        Some(Found::Unnamed) => format!("no space is named {name}"),
        Some(Found::Shards {
            space,
            map,
            standings,
        }) => {
            let kept: Vec<String> = map
                .iter()
                .map(|shard| {
                    let id = shard.id();
                    standings.get(&id).map_or_else(
                        || format!("{id} somewhere"),
                        |standing| {
                            let members = listening(standing.peers());
                            format!("{id} in {} with members {members}", standing.epoch())
                        },
                    )
                })
                .collect();
            format!("{name} is {space}, kept by {}", kept.join("; "))
        }
        Some(Found::Region {
            space,
            operator,
            region: Some(region),
        }) => format!(
            "{name} is {space}, run by {operator} with region meta {}",
            listening(region.entries())
        ),
        Some(Found::Region {
            space,
            operator,
            region: None,
        }) => format!(
            "{name} is {space}, run by {operator}, who has not said where its region meta listens"
        ),
        Some(_) => format!("error: {name} lives where this node does not know"),
    }
}

/// Has this node endorse, through `shard`'s blocks, the replacement of a
/// member that clearly stopped, reading the registry its terms follow
/// from this node's replica of it or else from its members.
async fn replace(net: Net<'_>, committees: &Committees, shard: ShardId) -> String {
    match crate::chores::committees::endorse::replace(net, committees, shard).await {
        Ok(None) => "none to replace".to_owned(),
        Ok(Some(change)) => format!(
            "ok: endorsed {shard} going on in {} with members {}",
            change.epoch(),
            listening(change.peers())
        ),
        Err(error) => format!("error: {error}"),
    }
}

/// Has this node endorse, through `shard`'s blocks, a split of the shard
/// if it grew past the ceiling the registry its terms follow sets.
async fn divide(net: Net<'_>, committees: &Committees, shard: ShardId) -> String {
    match crate::chores::committees::endorse::divide(net, committees, shard).await {
        Ok(None) => "none to split".to_owned(),
        Ok(Some(division)) => format!(
            "ok: endorsed splitting {shard} at {}",
            String::from_utf8_lossy(division.at())
        ),
        Err(error) => format!("error: {error}"),
    }
}

/// Has this node consent to the handover `wanted` through the blocks of
/// each of its shards that this node is a member of.
async fn convey(net: Net<'_>, committees: &Committees, wanted: &Wanted) -> String {
    match crate::chores::committees::convey::consent(net, committees, wanted).await {
        Ok((shards, _)) if shards.is_empty() => "none to consent to".to_owned(),
        Ok((shards, until)) => {
            let shards: Vec<String> = shards.iter().map(ToString::to_string).collect();
            let until = until.millis();
            format!(
                "ok: consented as a member of {} until {until}",
                shards.join(" and ")
            )
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Has this node carry the handover a registry holds open for a shard.
async fn carry(
    held: (Net<'_>, &Committees),
    caller: &SigningKey,
    of: (&SpaceName, ShardId),
) -> String {
    let carried = crate::chores::committees::convey::carry(held, caller, of);
    match Box::pin(carried).await {
        Ok((conveyance, at)) => format!("ok: handed over {conveyance} at {at}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Offers `shard` proofs of what the registry its terms follow lists for
/// it, from this node's replica of the registry or else from the
/// registry's members, and waits until the committee takes them.
async fn list(net: Net<'_>, committees: &Committees, shard: ShardId) -> String {
    match follow::follow(net, committees, shard).await {
        Ok((registry, version)) => format!("ok: {shard} follows {registry} at version {version}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Has this node's replica of `asked`, which leads it, hand its lead to
/// `to`.
async fn lead(store: &Store, asked: ShardId, to: NodeId) -> String {
    let Some(replica) = held(store).find(|replica| replica.shard_id() == asked) else {
        return format!("error: this node holds no replica of {asked}");
    };
    let shard = replica.shard_id();
    match replica.hand_over(to).await {
        Ok(()) => format!("ok: {shard} hands its lead to {to}"),
        Err(error) => format!("error on {shard}: {error}"),
    }
}

/// Has this node's replica of `shard` go on without what its disk lost.
fn forfeit(store: &Store, shard: ShardId) -> String {
    match store.forfeit(shard) {
        Ok(()) => format!("ok: {shard} goes on here without what the disk lost"),
        Err(error) => format!("error: {error}"),
    }
}

/// Who answers for the shard of `space` that holds `key`, as this node knows, or what
/// to show instead. The meta shard holds none of the cluster's keys.
async fn holder(
    store: &Store,
    ask: &Quic,
    space: &SpaceName,
    key: &[u8],
) -> Result<Holder, String> {
    let mut patience = holding::patience();
    drop(holding::meta_within(store, &mut patience).await);
    // Boxed: the meta shard's calls nest deeper than the console's
    // future can lay out.
    let space = Box::pin(space::resolve(store, ask, space))
        .await
        .map_err(|error| format!("error: {error}"))?;
    holding::answers(store, space, key, &mut patience)
        .await
        .ok_or_else(no_shard)
}

/// What a node of no cluster says of a key.
fn no_shard() -> String {
    "error: no shard on this node holds the key".to_owned()
}

/// Writes `batch`, of `key` alone, to the shard that holds it.
async fn write(net: Net<'_>, key: &Key, batch: WriteBatch) -> String {
    let (store, ask, _) = net;
    match holder(store, ask, &key.space, key.key.as_bytes()).await {
        Ok(Holder::Here(replica)) => logged(replica.write(batch).await),
        Ok(Holder::Elsewhere(space)) => elsewhere::write(net, space, batch).await,
        Err(error) => error,
    }
}

/// Waits until this node's replica of the meta shard, if it holds one,
/// knows its leader, as [`holding::elected`] does.
async fn meta_elected(store: &Store) {
    drop(meta(store).await);
}

/// What `show` makes of each BFT shard this node holds, one a line.
fn each_committee(
    committees: &Committees,
    show: impl Fn(ShardId, &BftReplica) -> String,
) -> String {
    committees
        .iter()
        .map(|(shard, replica)| show(*shard, replica))
        .collect::<Vec<_>>()
        .join("\n")
}

fn no_meta() -> String {
    "error: this node holds no replica of the meta shard".to_owned()
}

/// `value` as text on one line, as the console answers: its line breaks
/// written as `\n` and `\r`, so a value that holds them, as an object's
/// entry may, answers one line all the same.
pub(crate) fn one_line(value: &[u8]) -> String {
    String::from_utf8_lossy(value)
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

async fn get(replica: &Replica, key: &str) -> String {
    let read = replica
        .read(|state| {
            state
                .kv()
                .get(key.as_bytes())
                .map(|value| value.map(|value| one_line(&value)))
        })
        .await;
    match read {
        Ok(Ok(Some(value))) => value,
        Ok(Ok(None)) => "(none)".to_owned(),
        Ok(Err(error)) => format!("error: {error}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Splits the shard that holds `at` there; see [`crate::chores::balance::split::split`].
async fn split(store: &Store, ask: &Quic, at: &Key) -> String {
    match holder(store, ask, &at.space, at.key.as_bytes()).await {
        Ok(holder) => split_at(store, ask, holder, at.key.as_bytes()).await,
        Err(error) => error,
    }
}

/// Splits the shard that holds the key `at`, which `holder` says where to
/// find.
async fn split_at(store: &Store, ask: &Quic, holder: Holder, at: &[u8]) -> String {
    match holder {
        Holder::Here(replica) => {
            match crate::chores::balance::split::split(store, ask, replica.shard_id(), at).await {
                Ok(halves) => format!("ok: {} | {}", halves.left(), halves.right()),
                Err(error) => format!("error: {error}"),
            }
        }
        Holder::Elsewhere(space) => {
            match crate::chores::balance::split::elsewhere(store, ask, space, at).await {
                Ok((left, right)) => format!("ok: {left} splits, and {right} is the new half"),
                Err(error) => format!("error: {error}"),
            }
        }
    }
}

/// Splits the default space's shard where `slot` begins.
async fn split_slot(store: &Store, ask: &Quic, slot: Slot) -> String {
    let at = slot.start();
    match holder(store, ask, &SpaceName::default_name(), &at).await {
        Ok(holder) => split_at(store, ask, holder, &at).await,
        Err(error) => error,
    }
}

/// Reports every shard this node leads to the meta shard, then lists what
/// the meta shard records, one shard a line.
async fn shards(store: &Store, ask: &Quic) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    if let Err(error) = report::heartbeat(store, ask, &mut report::Beats::default()).await {
        return format!("error: {error}");
    }
    match Meta::new(&meta, ask).registry().await {
        Ok(registry) => {
            let lines: Vec<String> = registry.placements().map(ToString::to_string).collect();
            lines.join("\n")
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Lists where each node serves Redis clients, as the meta shard
/// records it, one a line.
async fn gateways(store: &Store, ask: &Quic) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    match Meta::new(&meta, ask).registry().await {
        Ok(registry) => {
            let lines: Vec<String> = registry
                .gateways()
                .map(|gateway| {
                    let host = gateway.host().map(|host| format!(" {host}"));
                    let host = host.unwrap_or_default();
                    format!("{} {}{host}", gateway.node(), gateway.addr())
                })
                .collect();
            if lines.is_empty() {
                "(none)".to_owned()
            } else {
                lines.join("\n")
            }
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Lists the keepers of chunks as the meta shard records them, one a line,
/// after the code of the layout there is.
async fn keepers(store: &Store, ask: &Quic) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    match Meta::new(&meta, ask).registry().await {
        Ok(registry) => {
            let mut lines = vec![registry.coding().to_string()];
            lines.extend(registry.seated().map(|(keeper, seats)| {
                let place = keeper.place().map(|place| format!(" in {place}"));
                let place = place.unwrap_or_default();
                format!("{} {}{place}: {seats} seats", keeper.node(), keeper.room())
            }));
            lines.join("\n")
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Has the node `id` keep no pieces of chunks any more.
async fn dismiss(store: &Store, ask: &Quic, id: NodeId) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    let gone = Announcement::NoKeeper(id);
    match Meta::new(&meta, ask).announce(gone).await {
        Ok(Reported::Recorded) => format!("ok: {id} keeps nothing any more"),
        Ok(_) => format!("error: {id} is no keeper"),
        Err(error) => format!("error: {error}"),
    }
}

/// Lists the spaces the meta shard records, one a line.
async fn spaces(store: &Store, ask: &Quic) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    match Meta::new(&meta, ask).registry().await {
        Ok(registry) => {
            let named = registry.spaces().map(|(name, space)| {
                let durability = registry.durability(space.id());
                let protection = registry.protection(space.id());
                format!("{name} {space} {durability} {protection}")
            });
            let mixed = registry.mixed().map(|mix| format!("mix {mix}"));
            named.chain(mixed).collect::<Vec<String>>().join("\n")
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Has `controllers`, and no one else, control the space `name`.
async fn control(store: &Store, ask: &Quic, name: SpaceName, controllers: Controllers) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    controlling(Box::pin(Meta::new(&meta, ask).control(name, controllers)).await)
}

/// Who controls the space `name`.
async fn controllers(store: &Store, ask: &Quic, name: SpaceName) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    controlling(Box::pin(Meta::new(&meta, ask).controllers(name)).await)
}

/// Who controls a space, as the meta shard found, on one line.
fn controlling(found: Result<Controlling, MetaError>) -> String {
    match found {
        Ok(Controlling::Controlled(space, controllers)) => {
            format!("ok: {space}'s controllers are {controllers}")
        }
        Ok(Controlling::Chartered(space)) => {
            format!("error: {space}'s controllers are those its charter names")
        }
        Ok(Controlling::Unknown(name)) => format!("error: there is no space {name}"),
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// The passages of the space `name` that best match `query`, as this node
/// indexed them if it holds all of the space, and as the leaders of its
/// shards did otherwise, one a line: the document's key, the passage's
/// number and its text on one line.
async fn search(net: Net<'_>, indexes: &Indexes, name: &SpaceName, query: &str) -> String {
    let (store, ask, _) = net;
    // Boxed: the meta shard's calls nest deeper than the console's
    // future can lay out.
    let space = match Box::pin(space::resolve(store, ask, name)).await {
        Ok(space) => space,
        Err(error) => return format!("error: {error}"),
    };
    let here = held(store).map(|replica| replica.shard());
    let found = if ShardMap::from_shards(space, here).is_some() {
        let found = indexes.search_here(space, query, usize::from(SEARCHED));
        found.map_err(|error| error.to_string())
    } else {
        Box::pin(elsewhere::search(net, space, query, SEARCHED)).await
    };
    match found {
        Ok(hits) if hits.is_empty() => format!("no passage of {name} matches"),
        Ok(hits) => hits
            .iter()
            .map(index::line)
            .collect::<Vec<String>>()
            .join("\n"),
        Err(error) => format!("error: {error}"),
    }
}

/// How many passages `search` shows.
const SEARCHED: u16 = 10;

/// Has the replicas of the space `name` keep its writes as
/// `durability` says.
async fn keep(store: &Store, ask: &Quic, name: SpaceName, durability: Durability) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    match Box::pin(Meta::new(&meta, ask).keep(name, durability)).await {
        Ok(Keeping::Kept(space, durability)) => format!(
            "ok: {space} keeps writes {durability}, on each node within {}s",
            crate::chores::KEPT_EVERY.as_secs()
        ),
        Ok(Keeping::Unkept(space)) => {
            format!("error: {space} syncs each write: its members answer for what they acknowledge")
        }
        Ok(Keeping::Unknown(name)) => format!("error: there is no space {name}"),
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Has the replicas of the space `name` protect their logs as
/// `protection` says.
async fn protect(store: &Store, ask: &Quic, name: SpaceName, protection: Protection) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    match Box::pin(Meta::new(&meta, ask).protect(name, protection)).await {
        Ok(Protecting::Protected(space, protection)) => format!(
            "ok: {space} keeps its logs {protection}, on each node within {}s",
            crate::chores::KEPT_EVERY.as_secs()
        ),
        Ok(Protecting::Unprotected(space)) => {
            format!("error: {space} is signed: its members sign what they vote for")
        }
        Ok(Protecting::Unknown(name)) => format!("error: there is no space {name}"),
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Gives one transaction leave to span the spaces `one` and `other`.
async fn mix(store: &Store, ask: &Quic, one: SpaceName, other: SpaceName) -> String {
    let Some(meta) = meta(store).await else {
        return no_meta();
    };
    let (shown_one, shown_other) = (one.to_string(), other.to_string());
    let client = Meta::new(&meta, ask);
    match Box::pin(client.mix(one, other)).await {
        Ok(Mixing::Allowed(mix)) => {
            let allowed =
                format!("ok: {shown_one} and {shown_other} may share a transaction, as {mix}");
            // The BFT side decides on proven grounds until its committee
            // amends its terms to take the CFT side's word.
            let registry = client.registry().await.ok();
            match registry
                .and_then(|registry| crash_side(registry.spaces().map(|(_, space)| space), mix))
            {
                Some(cft) => format!(
                    "{allowed}; amend the bft side's terms with `mix {}`",
                    cft.get()
                ),
                None => allowed,
            }
        }
        Ok(Mixing::Unknown(name)) => format!("error: there is no space {name}"),
        Ok(Mixing::Alike | _) => {
            format!("ok: {shown_one} and {shown_other} share a transaction without leave")
        }
        Err(error) => format!("error: {error}"),
    }
}

/// The crash fault tolerant one of the spaces `mix` lets share a
/// transaction, among `spaces`.
fn crash_side<'a>(mut spaces: impl Iterator<Item = &'a Space>, mix: Mix) -> Option<SpaceId> {
    let pair: [SpaceId; 2] = mix.spaces().into();
    spaces
        .find(|space| pair.contains(&space.id()) && space.assurance() == Assurance::Cft)
        .map(Space::id)
}

/// One block per shard: the shard, then what `show` says of its replica.
fn by_shard(store: &Store, show: impl Fn(&Replica) -> String) -> String {
    let lines: Vec<String> = held(store)
        .map(|replica| format!("{}{}", replica.shard(), show(&replica)))
        .collect();
    lines.join("\n")
}

/// Where each replica of the node stands, those that hold no state yet by the
/// number of their shard alone.
fn standing(store: &Store) -> String {
    let lines: Vec<String> = store
        .replicas()
        .iter()
        .map(|replica| {
            let status = replica.status();
            if replica.is_initialized() {
                format!("{}: {status:?}", replica.shard())
            } else {
                format!("{} holds nothing yet: {status:?}", replica.shard_id())
            }
        })
        .collect();
    lines.join("\n")
}

/// How `busy` its shard is, as its leader counted the ten seconds before,
/// and where it would split.
fn busy(busy: &Busy) -> String {
    let rate = busy.rate();
    let split = busy
        .split()
        .map_or_else(|| "no even split".to_owned(), ToString::to_string);
    format!(
        ": {} reads/s, {} writes/s, {} bytes/s; {split}",
        rate.reads(),
        rate.writes(),
        rate.bytes()
    )
}

fn logged<T: std::fmt::Display>(result: oleaph_raft::Result<T>) -> String {
    match result {
        Ok(log_id) => format!("ok at {log_id}"),
        Err(error) => format!("error: {error}"),
    }
}

/// One line per node, each after a line break: `voter` or `learner`, its
/// id and its peer.
fn members(members: &Members) -> String {
    seats(members, |_| None)
}

/// The lines of [`members`], each with the newest level that the member knows
/// where `runs` has which release it said it runs.
fn seats(members: &Members, runs: impl Fn(NodeId) -> Option<Release>) -> String {
    let lines: Vec<String> = members
        .peers()
        .map(|(id, peer)| {
            let role = if members.votes(id) {
                "voter"
            } else {
                "learner"
            };
            let knows = runs(id).map(|release| format!(", knows {}", release.newest()));
            format!("\n{role} {} {peer}{}", id.get(), knows.unwrap_or_default())
        })
        .collect();
    lines.concat()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::args::installation::Installation;
    use oleaph_consensus::{Members, NodeId, Peer};
    use oleaph_crypto::NodeSecret;
    use oleaph_meta::{Assurance, Mix, Space, SpaceName};
    use oleaph_shard::SpaceId;

    use oleaph_levels::{Level, Release};

    use super::{Command, Inquiry, Key, Region, Slot, Turn, members, seats};

    /// The line that changes this of the apps of a space.
    fn changes(name: SpaceName, installation: Installation) -> Command {
        Command::Inquire(name, Inquiry::Change(installation))
    }

    /// `key` of the default space.
    fn default(key: &str) -> Key {
        Key::new(SpaceName::default_name(), key.to_owned())
    }

    fn peer(id: u8) -> Peer {
        let key = NodeSecret::from_seed([id; 32]).transport_key();
        Peer::new(format!("127.0.0.1:700{id}").parse().unwrap(), key)
    }

    #[test]
    fn the_crash_fault_tolerant_side_of_a_mix_takes_the_word() {
        let (cft, bft, other) = (SpaceId::DEFAULT, SpaceId::new(7), SpaceId::new(8));
        let spaces = [
            Space::new(bft, Assurance::Bft),
            Space::new(other, Assurance::Cft),
            Space::new(cft, Assurance::Cft),
        ];
        let mix = Mix::new(cft, bft).unwrap();
        assert_eq!(super::crash_side(spaces.iter(), mix), Some(cft), "cft");
        assert_eq!(super::crash_side(spaces[..2].iter(), mix), None, "unknown");
    }

    #[test]
    fn a_line_grants_an_app_keys_outside_its_area() {
        let shop = || "shop".parse().unwrap();
        let name = || "games".parse::<SpaceName>().unwrap();
        assert_eq!(
            Command::parse("grant games shop read:users/ write:orders/"),
            Some(changes(
                name(),
                Installation::Grants(shop(), "write:orders/ read:users/".parse().unwrap())
            ))
        );
        assert_eq!(
            Command::parse("grant games shop write-graph"),
            Some(changes(
                name(),
                Installation::Grants(shop(), "write-graph".parse().unwrap())
            ))
        );
        assert_eq!(
            Command::parse("grant games shop none"),
            Some(changes(
                name(),
                Installation::Grants(shop(), oleaph_storage::Grants::NONE)
            ))
        );
        assert_eq!(Command::parse("grant games shop users/"), None);
        assert_eq!(Command::parse("grant games shop"), None);
    }

    #[test]
    fn a_line_limits_what_an_app_spends() {
        let shop = || "shop".parse().unwrap();
        let name = || "games".parse::<SpaceName>().unwrap();
        assert_eq!(
            Command::parse("limit games shop stores 1000 burns none"),
            Some(changes(
                name(),
                Installation::Limits(shop(), "stores 1000 burns none".parse().unwrap())
            ))
        );
        assert_eq!(
            Command::parse("limit games shop none"),
            Some(changes(
                name(),
                Installation::Limits(shop(), oleaph_storage::Limits::NONE)
            ))
        );
        assert_eq!(Command::parse("limit games shop stores 1000"), None);
    }

    #[test]
    fn a_line_says_how_many_nodes_answer_an_app_s_reads() {
        use oleaph_storage::Reads;
        let says = |line: &str| Command::parse(line);
        for (word, reads) in [("agreed", Reads::Agreed), ("one-node", Reads::OneNode)] {
            assert_eq!(
                says(&format!("reads games shop {word}")),
                Some(changes(
                    "games".parse().unwrap(),
                    Installation::Reads("shop".parse().unwrap(), reads)
                ))
            );
        }
        assert_eq!(says("reads games shop one"), None);
        assert_eq!(says("reads games one-node"), None);
        assert_eq!(Command::parse("limit games shop"), None);
    }

    #[test]
    fn a_line_sizes_the_apps_of_a_space() {
        let name = || "games".parse::<SpaceName>().unwrap();
        let sizes = "body 1 code 2 functions 3 globals 4";
        assert_eq!(
            Command::parse(&format!("sizes games {sizes}")),
            Some(changes(name(), Installation::Sizes(sizes.parse().unwrap())))
        );
        assert_eq!(
            Command::parse("sizes games default"),
            Some(changes(
                name(),
                Installation::Sizes(oleaph_storage::Sizes::DEFAULT)
            ))
        );
        assert_eq!(Command::parse("sizes games body 1"), None);
        assert_eq!(Command::parse("sizes games"), None);
    }

    #[test]
    fn a_line_says_whose_sign_ins_a_space_takes() {
        for (apps, taken) in [("7/id 1+2a01/id", "1+2a01/id 7/id"), ("none", "none")] {
            let line = format!("sign-ins games {apps}");
            let takes = Installation::SignIns(taken.parse().unwrap());
            let takes = changes("games".parse().unwrap(), takes);
            assert_eq!(Command::parse(&line), Some(takes));
        }
        for odd in ["sign-ins games", "sign-ins games id"] {
            assert_eq!(Command::parse(odd), None, "{odd}");
        }
    }

    #[test]
    fn a_line_installs_removes_and_guards_apps() {
        let shop = || "shop".parse().unwrap();
        let name = || "games".parse::<SpaceName>().unwrap();
        assert_eq!(
            Command::parse("install games shop shop.wasm"),
            Some(changes(
                name(),
                Installation::App(shop(), "shop.wasm".into())
            ))
        );
        assert_eq!(
            Command::parse("uninstall games shop"),
            Some(changes(name(), Installation::Removal(shop())))
        );
        assert_eq!(
            Command::parse("writers games apps"),
            Some(changes(
                name(),
                Installation::Writers(oleaph_storage::Writers::Apps)
            ))
        );
        assert_eq!(
            Command::parse("fuel games 1000"),
            Some(changes(
                name(),
                Installation::Fuel(oleaph_storage::Fuel::new(1000))
            ))
        );
        assert_eq!(Command::parse("fuel games lots"), None);
        assert_eq!(
            Command::parse("read-fuel games 1000"),
            Some(changes(
                name(),
                Installation::ReadFuel("1000".parse().unwrap())
            ))
        );
        assert_eq!(
            Command::parse("outcalls games api.example.com:443 [::1]:8080"),
            Some(changes(
                name(),
                Installation::Destinations("[::1]:8080 api.example.com:443".parse().unwrap())
            ))
        );
        assert_eq!(
            Command::parse("outcalls games none"),
            Some(changes(
                name(),
                Installation::Destinations(oleaph_storage::Destinations::NONE)
            ))
        );
        assert_eq!(
            Command::parse("searchable games text"),
            Some(changes(
                "games".parse().unwrap(),
                Installation::Searchable(oleaph_storage::Searchable::Text)
            ))
        );
        assert_eq!(
            Command::parse("searchable games judged"),
            Some(changes(
                "games".parse().unwrap(),
                Installation::Searchable(oleaph_storage::Searchable::Judged)
            ))
        );
        assert_eq!(Command::parse("searchable games yes"), None);
        assert_eq!(
            Command::parse("changes games kept"),
            Some(changes(
                "games".parse().unwrap(),
                Installation::Recording(oleaph_storage::Recording::Changes)
            ))
        );
        assert_eq!(Command::parse("changes games yes"), None);
        assert_eq!(
            Command::parse("search games green  tea"),
            Some(Command::Search(
                "games".parse().unwrap(),
                "green tea".to_owned()
            ))
        );
        assert_eq!(
            Command::parse("search games"),
            None,
            "nothing to search for"
        );
        assert_eq!(Command::parse("outcalls games"), None);
        assert_eq!(Command::parse("outcalls games Bad_Host"), None);
        assert_eq!(Command::parse("apps"), Some(Command::Apps));
        assert_eq!(Command::parse("install games Shop! shop.wasm"), None);
        assert_eq!(Command::parse("writers games some"), None);
    }

    #[test]
    fn a_line_names_the_shard_and_the_voter_to_lead() {
        assert_eq!(
            Command::parse("lead 3 2"),
            Some(Command::Lead(super::ShardId::new(3), NodeId::new(2)))
        );
        assert_eq!(Command::parse("lead 3"), None);
        assert_eq!(Command::parse("lead s 2"), None);
        assert_eq!(
            Command::parse("forfeit 3"),
            Some(Command::Forfeit(super::ShardId::new(3)))
        );
        assert_eq!(Command::parse("forfeit"), None);
    }

    #[test]
    fn a_line_splits_where_a_slot_begins() {
        assert_eq!(
            Command::parse("split slot 5461"),
            Some(Command::SplitSlot(Slot::new(5461).unwrap()))
        );
        assert_eq!(Command::parse("split slot 16384"), None);
        assert_eq!(Command::parse("split slot x"), None);
    }

    #[test]
    fn a_line_asks_where_nodes_serve_redis_clients() {
        assert_eq!(Command::parse("gateways"), Some(Command::Gateways));
        assert_eq!(Command::parse("gateways 1"), None);
        assert_eq!(Command::parse("rooms"), Some(Command::Rooms));
        let dismiss = Command::Dismiss(NodeId::new(3));
        assert_eq!(Command::parse("dismiss 3"), Some(dismiss));
        assert_eq!(Command::parse("load"), Some(Command::Load));
        assert_eq!(Command::parse("load 1"), None);
        assert_eq!(Command::parse("senders"), Some(Command::Senders));
    }

    #[test]
    fn handovers_parse_into_commands() {
        let shard = oleaph_shard::ShardId::new(40);
        let carry = Command::Carry("payments".parse().unwrap(), shard);
        assert_eq!(Command::parse("carry payments 40"), Some(carry));
        assert_eq!(Command::parse("carry Payments 40"), None);
        assert!(matches!(
            Command::parse("convey 40 91 a.. until 7"),
            Some(Command::Convey(_))
        ));
        assert_eq!(Command::parse("convey 40 91 a.. until"), None);
    }

    #[test]
    fn lines_parse_into_commands() {
        let key = peer(4).key().to_string();
        let payments: SpaceName = "payments".parse().unwrap();
        for (line, command) in [
            (
                "put k v",
                Some(Command::Put {
                    key: default("k"),
                    value: "v".to_owned(),
                }),
            ),
            (
                "put k v in payments",
                Some(Command::Put {
                    key: Key::new(payments.clone(), "k".to_owned()),
                    value: "v".to_owned(),
                }),
            ),
            ("del k", Some(Command::Delete(default("k")))),
            ("split m", Some(Command::Split(default("m")))),
            (
                "get k in payments",
                Some(Command::Get(Key::new(payments.clone(), "k".to_owned()))),
            ),
            ("get k in Payments", None),
            ("get k payments", None),
            ("get k in", None),
            ("shards", Some(Command::Shards)),
            (
                "space payments cft",
                Some(Command::Space(payments.clone(), Assurance::Cft)),
            ),
            ("space payments raft", None),
            ("space payments", None),
            ("spaces", Some(Command::Spaces)),
            (
                "mix default payments",
                Some(Command::Mix(SpaceName::default_name(), payments)),
            ),
            ("turns", Some(Command::Turns)),
            (
                "replacements 90",
                Some(Command::Replacements(oleaph_shard::ShardId::new(90))),
            ),
            (
                "replace 40",
                Some(Command::Replace(oleaph_shard::ShardId::new(40))),
            ),
            (
                "divide 40",
                Some(Command::Divide(oleaph_shard::ShardId::new(40))),
            ),
            ("mix default", None),
            ("mix default Payments", None),
            (
                "find registry logs",
                Some(Command::Find(
                    std::path::PathBuf::from("registry"),
                    "logs".parse().unwrap(),
                )),
            ),
            ("find registry Logs", None),
            ("find logs", None),
            ("split m 2", None),
            ("  get   k ", Some(Command::Get(default("k")))),
            ("status", Some(Command::Status)),
            ("members", Some(Command::Members)),
            (
                &format!("add 4 127.0.0.1:7004 {key}"),
                Some(Command::Add(NodeId::new(4), peer(4))),
            ),
            ("promote 4", Some(Command::Promote(NodeId::new(4)))),
            ("drain 2", Some(Command::Drain(NodeId::new(2)))),
            ("undrain 2", Some(Command::Undrain(NodeId::new(2)))),
            ("remove 2", Some(Command::Remove(NodeId::new(2)))),
            ("level", Some(Command::Level(Turn::Show))),
            ("level raise", Some(Command::Level(Turn::Raise))),
            ("level lower", Some(Command::Level(Turn::Lower))),
            ("level settle", Some(Command::Level(Turn::Settle))),
            ("level hold", Some(Command::Level(Turn::Hold))),
            ("level resume", Some(Command::Level(Turn::Resume))),
            ("level 2", None),
            ("moves", Some(Command::Region(Region::Moves))),
            ("flush 3", Some(Command::Region(Region::Flush(3)))),
            ("stop 3", Some(Command::Region(Region::Stop(3)))),
            ("quit", Some(Command::Quit)),
            ("backup b", Some(Command::Backup("b".into()))),
            ("backup", None),
            ("put k", None),
            ("promote four", None),
            ("add 4 nowhere key", None),
            ("", None),
        ] {
            assert_eq!(Command::parse(line), command, "{line:?}");
        }
    }

    #[test]
    fn lines_on_committees_parse_into_commands() {
        for (line, command) in [
            ("committees", Some(Command::Committees)),
            (
                "renew 40",
                Some(Command::Renew(oleaph_shard::ShardId::new(40))),
            ),
            ("renew", None),
            ("endorse p", Some(Command::Endorse("p".into()))),
            ("change p", Some(Command::Change("p".into()))),
            ("endorse", None),
            ("change p q", None),
            ("terms", Some(Command::Terms)),
            ("vouchers", Some(Command::Vouchers)),
            ("consent a", Some(Command::Consent("a".into()))),
            ("amend a", Some(Command::Amend("a".into()))),
            ("amend", None),
            (
                "list 40",
                Some(Command::List(oleaph_shard::ShardId::new(40))),
            ),
            ("list x", None),
        ] {
            assert_eq!(Command::parse(line), command, "{line:?}");
        }
    }

    #[test]
    fn members_show_roles_and_peers() {
        let membership = Members::new(
            BTreeSet::from([NodeId::new(1)]),
            BTreeMap::from([(NodeId::new(1), peer(1)), (NodeId::new(2), peer(2))]),
            0,
        );
        assert_eq!(
            members(&membership),
            format!("\nvoter 1 {}\nlearner 2 {}", peer(1), peer(2)),
            "listing"
        );
        let second = Level::FIRST.next();
        let runs = |id: NodeId| (id == NodeId::new(1)).then(|| Release::of(second));
        assert_eq!(
            seats(&membership, runs),
            format!(
                "\nvoter 1 {}, knows level 2\nlearner 2 {}",
                peer(1),
                peer(2)
            ),
            "with what the first said"
        );
    }
}
