import Lean.Data.Json
import Dag.Sim

/-!
# The rules against the Quint model

Follows recorded runs of `specs/dag/dag.qnt` with the definitions the
theorems are about. After each step of a run it checks that

- each block made is one that `Step` allows its author;
- each honest member may take in the blocks that it took in there, and, when
  it took in all it could, none of the others;
- when an honest member commits, it decides the same slots alike, and commits
  the same sub-DAGs.

`Sim.act_step` proves that what it follows is a run of the theorems.

Usage: `replay FILE...`, traces in the Informal Trace Format of the instances
of `dag.qnt` whose schedule is `turns`.
-/

open Lean (Json)
namespace Dag.Replay

structure Name where
  round : Nat
  author : String
  version : Nat
deriving DecidableEq, Ord, Repr

/-- What a trace says of a block. -/
structure Said where
  refs : List Name
  claims : List (Nat × Claim Name)

/-- A state of the model. -/
structure Snapshot where
  action : String
  blocks : List (Name × Said)
  /-- Each honest member's blocks and the round it last committed. -/
  members : List (String × List Name × Nat)
  outputs : List (List (Decision Name) × List (List Name))
  /-- The member the step was of, if it was one's. -/
  who : Option String

/-! ## Reading a trace -/

abbrev Read := Except String

def nat (j : Json) : Read Nat := do
  match j.getObjVal? "#bigint" with
  | .ok big =>
    let digits ← big.getStr?
    let some n := digits.toNat? | throw s!"not a number: {digits}"
    return n
  | .error _ => j.getNat?

def list (j : Json) : Read (List Json) := do
  match j with
  | .arr items => return items.toList
  | _ => match j.getObjVal? "#set" with
    | .ok set => return (← set.getArr?).toList
    | .error _ => return (← (← j.getObjVal? "#map").getArr?).toList

def pairs (j : Json) : Read (List (Json × Json)) := do
  (← list j).mapM fun pair => return (← pair.getArrVal? 0, ← pair.getArrVal? 1)

def name (j : Json) : Read Name := do
  return ⟨← nat (← j.getObjVal? "round"), ← (← j.getObjVal? "author").getStr?,
    ← nat (← j.getObjVal? "version")⟩

def names (j : Json) : Read (List Name) := do (← list j).mapM name

def variant (j : Json) : Read (String × Json) := do
  return (← (← j.getObjVal? "tag").getStr?, ← j.getObjVal? "value")

def said (j : Json) : Read Said := do
  let claims ← (← pairs (← j.getObjVal? "claims")).filterMapM fun (rank, claim) => do
    let rank ← nat rank
    match ← variant claim with
    | ("NoClaim", _) => return none
    | ("CertCommit", b) => return some (rank, .commit (← name b))
    | ("CertSkip", _) => return some (rank, .skip)
    | (other, _) => throw s!"no claim: {other}"
  return ⟨← names (← j.getObjVal? "refs"), claims⟩

def decision (j : Json) : Read (Decision Name) := do
  match ← variant j with
  | ("Commit", b) => return .commit (← name b)
  | ("Skip", _) => return .skip
  | (other, _) => throw s!"no decision: {other}"

/-- The variable `key` of the instance a state is of. -/
def variable' (state : Json) (key : String) : Read Json := do
  let some (_, value) := (← state.getObj?).toList.find? fun (name, _) =>
      name.endsWith s!"::{key}"
    | throw s!"no variable {key}"
  return value

def snapshot (state : Json) : Read Snapshot := do
  let blocks ← (← pairs (← variable' state "blocks")).mapM fun (b, content) =>
    return (← name b, ← said content)
  let members ← (← pairs (← variable' state "replicas")).mapM fun (v, replica) =>
    return (← v.getStr?, ← names (← replica.getObjVal? "seen"),
      ← nat (← replica.getObjVal? "committed"))
  let outputs ← (← list (← variable' state "outputs")).mapM fun output =>
    return (← (← list (← output.getObjVal? "decided")).mapM decision,
      ← (← list (← output.getObjVal? "subdags")).mapM names)
  let who ← match ← variant (← (← state.getObjVal? "mbt::nondetPicks").getObjVal? "v") with
    | ("Some", v) => pure (some (← v.getStr?))
    | _ => pure none
  return ⟨← (← state.getObjVal? "mbt::actionTaken").getStr?, blocks, members, outputs, who⟩

/-! ## Following it -/

/-- What an instance of the model fixes, which its traces do not say. -/
structure Instance where
  spare : Option Nat := none
  ranks : Nat := 1
  depth : Nat := 64
  /-- Whether the model refuses no more than `acceptable` does: not where few
  commands may wait, which the theorems leave out. -/
  refuses : Bool := true

def instanceOf (trace : String) : Instance :=
  match (trace.splitOn "-").head! with
  | "n4f0g" => { depth := 3 }
  | "n4f0p" => { depth := 2 }
  | "n4f1w" => { refuses := false }
  | "n4f1p0" => { spare := some 0 }
  | "n4f1k2" => { ranks := 2 }
  | _ => {}

/-- The earlier rounds first. -/
def sorted (bs : List Name) : List Name :=
  bs.mergeSort fun a b => a.round < b.round || (a.round == b.round && a.version ≤ b.version)

def committee (n : Nat) (of : Instance) : Read Committee :=
  let f := (n - 1) / 3
  let p := of.spare.getD (min f ((n - 3 * f + 1) / 2))
  if h : 0 < n ∧ 3 * f + 1 ≤ n ∧ p ≤ f ∧ 0 < of.ranks ∧ 0 < of.depth then
    .ok
      { n := n
        f := f
        p := p
        ranks := of.ranks
        depth := of.depth
        leader := fun r k => ⟨(r - 1 + k) % n, Nat.mod_lt _ h.1⟩
        third := h.2.1
        spare := h.2.2.1
        ranks_pos := h.2.2.2.1
        depth_pos := h.2.2.2.2 }
  else .error s!"no committee of {n}"

/-- What happened along a trace. -/
structure Tally where
  taken : Nat := 0
  refused : Nat := 0
  decided : Nat := 0

def follow (K : Committee) (of : Instance) (states : List Snapshot) : Read Tally := do
  let some final := states.getLast? | throw "no states"
  let some initial := states.head? | throw "no states"
  -- `n1`, `n2` and so on are members 0, 1 and so on.
  let member (author : String) : Read (Fin K.n) := do
    let some number := (author.drop 1).toNat? | throw s!"no member: {author}"
    if h : number - 1 < K.n then return ⟨number - 1, h⟩ else throw s!"no member: {author}"
  let mut authors : List (Name × Fin K.n) := []
  for (b, _) in final.blocks do authors := (b, ← member b.author) :: authors
  let some (_, someone) := authors.head? | throw "no blocks"
  let content : Content K Name :=
    { author := fun b => (authors.lookup b).getD someone
      round := Name.round
      refs := fun b => ((final.blocks.lookup b).map Said.refs).getD []
      claim := fun b k => (final.blocks.lookup b).bind fun of => of.claims.lookup k }
  let honest ← initial.members.mapM fun (v, _) => member v
  let faulty (v : Fin K.n) : Bool := !honest.contains v
  unless count faulty ≤ K.f do throw "too many liars"
  let genesis := initial.blocks.map Prod.fst
  let mut sim : Sim K Name := ⟨genesis, fun _ => ⟨genesis, [], [], 0⟩⟩
  let mut tally : Tally := {}
  let last := final.blocks.foldl (fun r (b, _) => max r b.round) 0
  for (state, number) in states.zipIdx do
    let at' := s!"state {number}, {state.action}"
    let act (sim : Sim K Name) (a : Act K Name) (what : String) : Read (Sim K Name) := do
      let some next := sim.act content faulty a | throw s!"{at'}: {what}"
      -- The members as a table, not as functions of functions.
      let table := (List.finRange K.n).map fun v => (v, next.members v)
      let idle : Member Name := ⟨[], [], [], 0⟩
      return { next with members := fun v => (table.lookup v).getD idle }
    for b in sorted (state.blocks.map Prod.fst) do
      unless sim.made.contains b do
        sim ← act sim (.make b) s!"the author of {repr b} may not make it"
    for (who, seen, committed) in state.members do
      let v ← member who
      for b in sorted seen do
        unless (sim.members v).dag.contains b do
          sim ← act sim (.take v b) s!"{who} may not take in {repr b}"
          tally := { tally with taken := tally.taken + 1 }
      unless state.who == some who do
        unless committed == (sim.members v).last do throw s!"{at'}: {who} commits"
        continue
      if state.action == "take" && of.refuses then
        for (b, _) in state.blocks do
          let m := sim.members v
          unless m.dag.contains b do
            if acceptable content m.dag m.last b then
              throw s!"{at'}: {who} may take in {repr b}, which it leaves"
            tally := { tally with refused := tally.refused + 1 }
      if state.action == "commit" then
        let before := (sim.members v).decided.length
        for _ in List.range (last * K.ranks) do
          if (sim.act content faulty (.decide v (last * K.ranks))).isNone then break
          sim ← act sim (.decide v (last * K.ranks)) "decides"
        let m := sim.members v
        let subdags := m.subdags.map fun sub => (state.blocks.map Prod.fst).filter sub
        unless state.outputs.any (fun (decided, model) => decided == m.decided &&
            model.length == subdags.length &&
            (model.zip subdags).all fun (a, b) => a.all b.contains && b.all a.contains) do
          throw s!"{at'}: {who} decides {repr m.decided}, which the model does not"
        unless committed == m.last do throw s!"{at'}: {who} commits up to {m.last}"
        tally := { tally with decided := tally.decided + (m.decided.length - before) }
  return tally

def replay (path : System.FilePath) : IO Tally := do
  let text ← IO.FS.readFile path
  IO.ofExcept do
    let trace ← Json.parse text
    let states ← (← (← trace.getObjVal? "states").getArr?).toList.mapM snapshot
    let of := instanceOf (path.fileName.getD "")
    let some initial := states.head? | throw "no states"
    follow (← committee initial.blocks.length of) of states

end Dag.Replay

open Dag.Replay in
def main (paths : List String) : IO UInt32 := do
  if paths.isEmpty then
    IO.eprintln "usage: replay FILE..."
    return 2
  let mut all : Tally := {}
  for path in paths do
    try
      let one ← replay path
      all := ⟨all.taken + one.taken, all.refused + one.refused, all.decided + one.decided⟩
    catch error =>
      IO.eprintln s!"{path}: {error}"
      return 1
  IO.println s!"{paths.length} runs followed: {all.taken} blocks taken in, {all.refused} left, \
    {all.decided} slots decided"
  return 0
