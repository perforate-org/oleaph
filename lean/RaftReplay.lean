import Itf
import Raft.Sim

/-!
# The rules of the CFT consensus against its Quint model

Follows recorded runs of `specs/raft/raft.qnt` with the steps that the theorems
are about. One step of the model is a few of `Raft.Step`, and each has to be
allowed. After each, every replica here holds what the one there does: the same
term, vote, log, disk, role, memory, incarnation, dropped log and commit.

`State.act` gives out no state without the proof that `Step` leads to it, so
what this follows is a run of the theorems. What it does not follow is a run in
which some replica keeps its log loose: it stops there, and says so.

Usage: `raft-replay FILE...`, traces in the Informal Trace Format of the
instances of `raft.qnt`.
-/

open Lean (Json)
open Itf
namespace Raft.Replay

/-! ## Reading a trace -/

/-- A replica of the model. -/
structure Said (n : Nat) where
  term : Nat
  voted : Option (Fin n × Nat)
  log : Log (Fin n) String
  disk : Log (Fin n) String
  role : String
  memory : String
  incarnation : Nat
  ended : Mark
  healing : Nat
  verified : Nat
  commit : Nat
  /-- How much of its log a snapshot holds. -/
  base : Nat
  loose : Bool
  reviving : Bool
  granted : List (Fin n)
  matched : List (Fin n × Nat)
  incarnations : List (Fin n × Nat)
  /-- As a leader, the index of the entry it appended for one that was empty. -/
  since : List (Fin n × Nat)

/-- A message that a step reads. -/
inductive Mail (n : Nat) where
  | request (term : Nat) (who : Fin n) (inc : Nat)
  | vote (term : Nat) (to : Fin n) (inc : Nat)
  | append (m : Append (Fin n) String)
  | ack (term : Nat) (to : Fin n)
  | snapshot (m : Snapshot (Fin n) String)
  | dismiss (term : Nat) (to : Fin n)
  | other (to : Fin n)
  /-- It changes nothing here. -/
  | nothing

structure Snap (n : Nat) where
  action : String
  replicas : List (Fin n × Said n)
  /-- Of the requests for votes: the candidate, its term and incarnation, and
  whom it met in which. -/
  requests : List (Fin n × Nat × Nat × List (Fin n × Nat))
  /-- The votes granted: the term, the voter, the candidate and its
  incarnation. -/
  grants : List (Nat × Fin n × Fin n × Nat)
  who : Option (Fin n)
  peer : Option (Fin n)
  prev : Option Nat
  upto : Option Nat
  was : Option String
  mail : Option (Mail n)
  voter : Option (Fin n)

section
variable (n : Nat)

def member (j : Json) : Read (Fin n) := do
  let name ← j.getStr?
  let some number := (name.drop 1).toNat? | throw s!"no replica: {name}"
  if h : number - 1 < n then return ⟨number - 1, h⟩ else throw s!"no replica: {name}"

def group (j : Json) : Read (List (Fin n)) := do
  return (← (← list j).mapM (member n)).mergeSort

/-- A number, or none for -1. -/
def natural (j : Json) : Read (Option Nat) := do
  let written ← match j.getObjVal? "#bigint" with
    | .ok big => big.getStr?
    | .error _ => pure j.compress
  if written == "-1" then return none
  let some number := written.toNat? | throw s!"not a number: {written}"
  return some number

def entry (j : Json) : Read (Entry (Fin n) String) := do
  let payload ← match ← variant (← j.getObjVal? "payload") with
    | ("Blank", _) => pure .blank
    | ("Command", c) => pure (.command (← c.getStr?))
    | ("Change", m) => pure (.change ⟨← group n (← m.getObjVal? "old"),
        ← group n (← m.getObjVal? "new"), ← group n (← m.getObjVal? "learners")⟩)
    | (other, _) => throw s!"no payload: {other}"
  return ⟨← nat (← j.getObjVal? "term"), payload⟩

def entries (j : Json) : Read (Log (Fin n) String) := do (← list j).mapM (entry n)

def counts (j : Json) : Read (List (Fin n × Nat)) := do
  (← pairs j).filterMapM fun (v, k) =>
    return (← natural k).map ((← member n v), ·)

def said (j : Json) : Read (Said n) := do
  let field key := j.getObjVal? key
  let number key := do nat (← field key)
  let ended ← field "ended"
  let voted ← match ← natural (← field "votedIn") with
    | none => pure none
    | some inc => pure (some (← member n (← field "voted"), inc))
  return {
    term := ← number "term"
    voted
    log := ← entries n (← field "log")
    disk := ← entries n (← field "disk")
    role := (← variant (← field "role")).1
    memory := (← variant (← field "recall")).1
    incarnation := ← number "incarnation"
    ended := ⟨← nat (← ended.getObjVal? "term"), ← nat (← ended.getObjVal? "index")⟩
    healing := ← number "healing"
    verified := ← number "verified"
    commit := ← number "commit"
    base := ← number "base"
    loose := ← (← field "loose").getBool?
    reviving := ← (← field "reviving").getBool?
    granted := ← group n (← field "granted")
    matched := ← counts n (← field "matched")
    incarnations := ← counts n (← field "incarnations")
    since := ← counts n (← field "since") }

def mail (j : Json) : Read (Mail n) := do
  let (kind, m) ← variant j
  let number key := do nat (← m.getObjVal? key)
  let who key := do member n (← m.getObjVal? key)
  match kind with
  | "RequestVote" => return .request (← number "term") (← who "from") (← number "incarnation")
  | "Vote" => return .vote (← number "term") (← who "to") (← number "asked")
  | "Append" => return .append {
      term := ← number "term", to := ← who "to", prev := ← number "prev"
      prevTerm := ← number "prevTerm", entries := ← entries n (← m.getObjVal? "entries")
      commit := ← number "commit", name := ← natural (← m.getObjVal? "incarnation")
      whole := ← (← m.getObjVal? "whole").getBool? }
  | "Ack" => return .ack (← number "term") (← who "to")
  | "Snapshot" => return .snapshot {
      term := ← number "term", to := ← who "to", state := ← entries n (← m.getObjVal? "state") }
  | "Dismiss" => return .dismiss (← number "term") (← who "to")
  | "PreVoted" | "Handover" => return .other (← who "to")
  | "PreVote" | "Inquiry" => return .nothing
  | other => throw s!"no message: {other}"

/-- What the step picked for `key`. -/
def pick {α : Type} (state : Json) (key : String) (read : Json → Read α) : Read (Option α) := do
  match (← state.getObjVal? "mbt::nondetPicks").getObjVal? key with
  | .error _ => return none
  | .ok picked => match ← variant picked with
    | ("Some", value) => return some (← read value)
    | _ => return none

def snap (state : Json) : Read (Snap n) := do
  let replicas ← (← pairs (← variable' state "replicas")).mapM fun (v, r) =>
    return (← member n v, ← said n r)
  let messages ← (← list (← variable' state "messages")).mapM variant
  let requests ← messages.filterMapM fun (kind, m) => do
    unless kind == "RequestVote" do return none
    let met ← (← list (← m.getObjVal? "met")).mapM fun pair => do
      let pair ← pair.getObjVal? "#tup"
      return (← member n (← pair.getArrVal? 0), ← nat (← pair.getArrVal? 1))
    return some (← member n (← m.getObjVal? "from"), ← nat (← m.getObjVal? "term"),
      ← nat (← m.getObjVal? "incarnation"), met)
  let grants ← messages.filterMapM fun (kind, m) => do
    unless kind == "Vote" do return none
    unless (← variant (← m.getObjVal? "verdict")).1 == "Granted" do return none
    return some (← nat (← m.getObjVal? "term"), ← member n (← m.getObjVal? "from"),
      ← member n (← m.getObjVal? "to"), ← nat (← m.getObjVal? "asked"))
  return {
    action := ← (← state.getObjVal? "mbt::actionTaken").getStr?
    replicas, requests, grants
    who := ← pick state "r" (member n)
    peer := ← pick state "peer" (member n)
    prev := ← pick state "prev" nat
    upto := ← pick state "upto" nat
    was := ← pick state "was" fun j => return (← variant j).1
    mail := ← pick state "m" (mail n)
    voter := ← pick state "voter" (member n) }

end

/-! ## Following it -/

variable {n : Nat} {initial : List (Fin n)}

/-- A run so far and what was done in it, or why there is none. -/
abbrev Follow (initial : List (Fin n)) := StateT (Run initial String × List String) Read

def act (a : Act n String) (what : String) : Follow initial Unit := do
  let (r, done) ← get
  let some next := r.act a | throw s!"not allowed: {what}"
  set (next.tidy, what :: done)

def rep (v : Fin n) : Follow initial (Replica (Fin n) String) := return (← get).1.1.rep v

/-- A leader counts itself for what its disk holds. -/
def counted (v : Fin n) : Follow initial Nat := do
  let r ← rep v
  if r.memory = .empty ∨ r.memory = .founding then return 0
  let held := ((r.log.zip r.disk).takeWhile fun (a, b) => a == b).length
  act (.ack v held) "a leader counts itself"
  return held

/-- Whom the leader `v` knows to hold its first `upto` entries. -/
def holders (v : Fin n) (said : Said n) (upto : Nat) : Follow initial (Fin n → Bool) := do
  let own ← counted v
  return fun u => upto ≤ if u = v then own else (said.matched.lookup u).getD 0

def memory (name : String) : Follow initial Recall :=
  match name with
  | "Whole" => return .whole
  | "Damaged" => return .damaged
  | "Empty" => return .empty
  | "Founding" => return .founding
  | other => throw s!"no memory here: {other}"

/-- What `v` does from `old` to `new`, in the step to `state`. -/
def moves (v : Fin n) (old new : Said n) (before state : Snap n) : Follow initial Unit := do
  let hears (term : Nat) : Follow initial Unit := do
    if (← rep v).term < term then act (.hear v term) "hears"
  let heals : Follow initial Unit := do
    if new.memory == "Whole" then
      match (← rep v).memory with
      | .whole => pure ()
      | .founding => act (.settle v) "settles"
      | _ => act (.heal v) "heals"
  let stands : Follow initial Unit := do
    if new.role == "Candidate" && new.term == old.term + 1 then
      let some (_, _, _, met) := state.requests.find? fun (who, term, inc, _) =>
          who == v && term == new.term && inc == new.incarnation
        | throw "no request"
      act (.stand v new.reviving fun u =>
        if u = v then new.incarnation else (met.lookup u).getD 0) "stands"
  match state.action, state.mail with
  | "found", _ => act (.found v) "founds"
  | "seed", _ => do
    act (.found v) "founds"
    act (.sync v) "syncs"
    act (.crash v 0) "starts"
    act (.begin v) "begins"
  | "sprout", _ => do
    act (.sprout v) "sprouts"
    act (.begin v) "begins"
  | "timeout", _ => stands
  | "propose", _ | "change", _ | "leave", _ => do
    let some e := new.log.getLast? | throw "no entry"
    act (.extend v e) "appends"
  | "inquire", _ => act (.ask v) "asks"
  | "sendAppend", _ | "sendPiece", _ => do
    let some peer := state.peer | throw "no peer"
    let some prev := state.prev | throw "no index"
    let name ← match old.since.lookup peer, old.incarnations.lookup peer with
      | none, name => pure name
      | some since, some inc => do
        let hold ← holders v old since
        let others := fun w => w ≠ peer && hold w
        if (members (← rep v).log).blocked others then
          act (.vouch v peer inc since others) "vouches"
          pure (some inc)
        else pure none
      | some _, none => throw "no incarnation"
    let long := (← rep v).log.length
    let upto ← match state.action, state.upto with
      | "sendAppend", _ => pure long
      | _, some upto => pure upto
      | _, none => throw "no end"
    act (.send v peer prev upto (upto == long) old.commit name) "sends"
  | "sendSnapshot", _ => do
    let some peer := state.peer | throw "no peer"
    act (.snap v peer old.base) "sends a snapshot"
  | "sync", _ => do
    act (.sync v) "syncs"
    heals
  | "ack", _ =>
    let held := ((old.log.zip old.disk).takeWhile fun (a, b) => a == b).length
    act (.ack v (min old.verified held)) "acknowledges"
  | "ackUpTo", _ => do
    let some upto := state.upto | throw "no end"
    act (.ack v upto) "acknowledges less"
  | "advanceCommit", _ => do
    let hold ← holders v old new.commit
    act (.commit v new.commit hold) "commits"
  | "crash", _ => act (.crash v new.commit) "crashes"
  | "crashApplied", _ => do
    if old.base < new.base then
      act (.land v new.commit) "puts its state in place of its log"
    act (.crash v new.commit) "crashes"
  | "relapse", _ => do
    act (.crash v new.commit) "crashes"
    act (.relapse v (← memory new.memory)) "relapses"
  | "damage", _ => act (.damage v new.disk.length new.incarnation new.commit) "is damaged"
  | "wipe", _ => act (.wipe v new.disk.length new.incarnation new.commit new.term) "is wiped"
  | _, some (.request term who inc) => do
    hears term
    let granted (s : Snap n) := s.grants.contains (term, v, who, inc)
    if granted state && (!granted before || new.voted != (← rep v).voted ||
        new.memory != old.memory) then
      let some q := (← get).1.1.reqs.find? fun q => q.term == term && q.who == who && q.inc == inc
        | throw "no request"
      act (.grant v q (old.memory == "Empty" && new.memory == "Whole")) "votes"
  | _, some (.vote term _ inc) => do
    hears term
    if new.role == "Leader" && old.role != "Leader" then
      let s := (← get).1.1
      let some q := s.reqs.find? fun q => q.term == term && q.who == v && q.inc == inc
        | throw "no request"
      let ballots := s.votes.filter fun b => b.req = q && new.granted.contains b.voter
      act (.elect v q ballots []) "is elected"
      if 0 < new.healing then act (.affirm v new.healing) "learns what it lacks"
  | _, some (.append m) => do
    hears m.term
    if new.log.isEmpty then act (.drop v new.incarnation) "drops its log"
    else
      act (.take v m) "takes an append"
      heals
  | _, some (.ack term _) => do
    hears term
    if old.log.length < new.log.length then
      let some e := new.log.getLast? | throw "no entry"
      act (.extend v e) "appends"
    if old.memory == "Empty" && (0 < new.healing || new.memory == "Whole") && old.healing == 0 then
      let first := (new.log.takeWhile fun e => e.term != new.term).length + 1
      let hold ← holders v new first
      act (.vouch v v new.incarnation first fun w => w ≠ v && hold w) "vouches for itself"
      act (.affirm v first) "learns what it lacks"
      heals
  | _, some (.snapshot m) => do
    hears m.term
    if old.base < new.base then act (.install v m) "takes a snapshot"
    else act (.learn v m) "holds a snapshot"
  | _, some (.dismiss term _) => do
    hears term
    act (.drop v new.incarnation) "drops its log"
  | _, some (.other _) => do
    if new.role == "Candidate" && old.role != "Candidate" then stands else hears new.term
  | _, _ => pure ()
  -- One that asks whether others would vote for it, hands over, retires, or
  -- gives up.
  if (← rep v).role != .follower && new.role != "Leader" && new.role != "Candidate" then
    act (.yield v) "yields"

/-- Whether `v` is what the model says it is. -/
def agrees (v : Fin n) (said : Said n) : Follow initial Unit := do
  let r ← rep v
  let role := match said.role with
    | "Leader" => Role.leader
    | "Candidate" => .candidate
    | _ => .follower
  unless r.term = said.term do throw s!"term {r.term}, not {said.term}"
  unless r.voted = said.voted do throw s!"vote {repr r.voted}, not {repr said.voted}"
  unless r.log = said.log do throw s!"log {repr r.log}, not {repr said.log}"
  unless r.disk = said.disk do throw s!"disk {repr r.disk}, not {repr said.disk}"
  unless r.role = role do throw s!"role {repr r.role}, not {said.role}"
  unless r.memory = (← memory said.memory) do throw s!"memory {repr r.memory}, not {said.memory}"
  unless r.inc = said.incarnation do throw s!"incarnation {r.inc}, not {said.incarnation}"
  unless r.ended = said.ended do throw s!"ended {repr r.ended}, not {repr said.ended}"
  unless r.commit = said.commit do throw s!"commit {r.commit}, not {said.commit}"
  unless said.verified ≤ r.verified do throw s!"verified {r.verified}, not {said.verified}"
  unless r.memory = .whole ∨ r.healing = said.healing do
    throw s!"healing {r.healing}, not {said.healing}"

/-- One replica leads term 1 and has committed its first entry with another:
`ledInit` of the model, whose replicas are known to be new. -/
def led : List (Act 4 String) :=
  let q : Request (Fin 4) String :=
    { term := 1, who := 0, inc := 0, log := [first [0, 1, 2]], revive := false, founding := true
      named := fun _ => 0, at_ := fun _ => 0 }
  let blank : Entry (Fin 4) String := ⟨1, .blank⟩
  [.found 0, .stand 0 false fun _ => 0, .hear 1 1, .grant 1 q false,
    .elect 0 q [⟨q, 1, 0, false, 0⟩, ⟨q, 0, 0, false, 0⟩] [], .sync 0, .settle 0, .send 0 1 0 2 true 0 none,
    .take 1 ⟨1, 1, 0, 0, [first [0, 1, 2], blank], 0, none, true⟩, .sync 1, .ack 1 2, .ack 0 2,
    .commit 0 2 fun u => u.val < 2]

/-- A change of the members left two replicas out, one of which never heard of
it: `leftInit`. -/
def left : List (Act 4 String) :=
  let blank : Entry (Fin 4) String := ⟨1, .blank⟩
  let joint : Entry (Fin 4) String := ⟨1, .change ⟨[0, 1, 2], [0, 3], []⟩⟩
  let two : Entry (Fin 4) String := ⟨1, .change ⟨[0, 3], [0, 3], []⟩⟩
  led ++ [.extend 0 joint, .sync 0] ++
    ([2, 3] : List (Fin 4)).flatMap (fun u =>
      [.send 0 u 0 3 true 2 none, .hear u 1, .take u ⟨1, u, 0, 0, [first [0, 1, 2], blank, joint], 2, none, true⟩,
        .sync u, .ack u 3]) ++
    [.ask 2, .ack 0 3, .commit 0 3 fun u => u != 1, .extend 0 two, .sync 0,
      .send 0 3 3 4 true 3 (some 0), .take 3 ⟨1, 3, 3, 1, [two], 3, some 0, true⟩, .sync 3, .ack 3 4, .ack 0 4,
      .commit 0 4 fun u => u.val % 3 == 0]

/-- The steps to the state that a trace starts in. -/
def prelude (n : Nat) (start : Snap n) : List (Act n String) :=
  if h : n = 4 then
    match start.replicas.head?.map fun (_, r) => r.log.length with
    | some 2 => h ▸ led
    | some 4 => h ▸ left
    | _ => []
  else []

/-- What happened along the traces. -/
structure Tally where
  runs : Nat := 0
  /-- How many of them came to a replica that keeps its log loose. -/
  loose : Nat := 0
  steps : Nat := 0
  /-- What was done, by the rules here. -/
  done : List String := []
  commits : Nat := 0
  leaders : Nat := 0

def follow (states : List (Snap n)) : Read Tally := do
  let some start := states.head? | throw "no states"
  -- The first three replicas found each shard that is recorded.
  let initial := (List.finRange n).take 3
  let known v := (start.replicas.lookup v).any fun r => r.memory == "Whole"
  let mut run : Run initial String × List String := (.start initial known, [])
  for a in prelude n start do
    run := (← (act a "a step to the start").run run).2
  for (v, said) in start.replicas do
    run := (← (agrees v said).run run).2
  let mut tally : Tally := { runs := 1 }
  let mut before := start
  for (state, number) in states.zipIdx.drop 1 do
    if state.replicas.any fun (_, r) => r.loose || r.memory == "Forgetful" then
      return { tally with loose := 1 }
    let to := match state.mail with
      | some (.request ..) | some .nothing => state.voter
      | some (.vote _ to _) | some (.ack _ to) | some (.dismiss _ to) | some (.other to) => some to
      | some (.append m) => some m.to
      | some (.snapshot m) => some m.to
      | none => state.who
    let place error := s!"state {number}, {state.action}, {repr to}: {error}"
    let some v := to | throw (place "nobody's step")
    let some old := before.replicas.lookup v | throw (place "no replica")
    let some new := state.replicas.lookup v | throw (place "no replica")
    let step : Follow initial Unit := do
      moves v old new before state
      for (u, said) in state.replicas do
        try agrees u said catch error => throw s!"{repr u}: {error}"
    run := (← (step.run run).mapError place).2
    tally := { tally with
      steps := tally.steps + 1
      done := run.2
      commits := run.1.1.certs.countP fun c => c.finding == .commit
      leaders := run.1.1.elections.length }
    before := state
  return tally

def replay (path : System.FilePath) : IO Tally := do
  let n ← Itf.states path fun state => return (← pairs (← variable' state "replicas")).length
  let states ← Itf.states path (snap (n.headD 0))
  IO.ofExcept (follow states)

end Raft.Replay

open Raft.Replay in
def main (paths : List String) : IO UInt32 := do
  if paths.isEmpty then
    IO.eprintln "usage: raft-replay FILE..."
    return 2
  let mut all : Tally := {}
  let mut failed := false
  for path in paths do
    try
      let one ← replay path
      all := ⟨all.runs + one.runs, all.loose + one.loose, all.steps + one.steps,
        one.done ++ all.done, all.commits + one.commits, all.leaders + one.leaders⟩
    catch error =>
      IO.eprintln s!"{path}: {error}"
      failed := true
  let counts := all.done.foldl (fun (m : Std.TreeMap String Nat) what =>
    m.insert what (m.getD what 0 + 1)) {}
  for (what, times) in counts do IO.println s!"{times} times one {what}"
  IO.println s!"{all.runs} runs followed, {all.loose} of them until a replica kept its log loose: \
    {all.steps} steps of the model by {all.done.length} of {counts.size} rules, {all.leaders} leaders, {all.commits} commits"
  return if failed then 1 else 0
