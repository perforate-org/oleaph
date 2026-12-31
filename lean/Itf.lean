import Lean.Data.Json

/-! # Traces in the Informal Trace Format, as Quint writes them -/

open Lean (Json)
namespace Itf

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

def variant (j : Json) : Read (String × Json) := do
  return (← (← j.getObjVal? "tag").getStr?, ← j.getObjVal? "value")

/-- The variable `key` of the instance a state is of. -/
def variable' (state : Json) (key : String) : Read Json := do
  let some (_, value) := (← state.getObj?).toList.find? fun (name, _) =>
      name.endsWith s!"::{key}"
    | throw s!"no variable {key}"
  return value

/-- The states of the trace in the file `path`, as `read` reads each. -/
def states {S : Type} (path : System.FilePath) (read : Json → Read S) : IO (List S) := do
  let text ← IO.FS.readFile path
  IO.ofExcept do
    (← (← (← Json.parse text).getObjVal? "states").getArr?).toList.mapM read

end Itf
