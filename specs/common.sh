# Shared by every spec's check.sh: the run sizes, the evaluator, and the
# sensitivity check. Sourced, not run.
#
# QUINT_SAMPLES  random runs per simulation          (default 2000)
# QUINT_STEPS    steps per random run                (default 40)
# QUINT_DEPTH    steps the model checker explores    (default 3)
# QUINT_TRACES   runs of each instance replayed against the code
#                                                    (default 100)

# Which checks run, the first argument of specs/check.sh: `all` (the
# default), `run` (the evaluator's: scenarios, mutants, simulations and
# trace validation) or `verify` (Apalache's bounded model checking). CI
# runs the two parts as two jobs.
part="${1:-all}"
case "$part" in
  all | run | verify) ;;
  *)
    echo "usage: specs/check.sh [all | run | verify]" >&2
    exit 2
    ;;
esac
runs() { [ "$part" = all ] || [ "$part" = "$1" ]; }

samples="${QUINT_SAMPLES:-2000}"
steps="${QUINT_STEPS:-40}"
depth="${QUINT_DEPTH:-3}"
traces="${QUINT_TRACES:-100}"
# The TypeScript evaluator ships with quint; the Rust one is fetched from
# GitHub's API on first use, which CI runners may be rate-limited on.
backend=(--backend typescript --verbosity 1)

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

step() { printf '\n== %s\n' "$*"; }

# Runs FUNCTION on each ARG in the background, as many at once as there
# are cores (quint keeps one busy), and prints each one's output in the
# order given once its batch is done. Fails if any of them failed.
# Batches rather than `wait -n`, which macOS's bash 3.2 lacks. FUNCTION
# finds its position among the ARGs in `side_index`.
#
# Usage: side_by_side FUNCTION ARG...
side_by_side() {
  local fn="$1" cores start index failed=0
  shift
  local -a args=("$@") pids
  cores="$(getconf _NPROCESSORS_ONLN 2> /dev/null || echo 2)"
  for ((start = 0; start < ${#args[@]}; start += cores)); do
    pids=()
    for ((index = start; index < start + cores && index < ${#args[@]}; index++)); do
      side_index="$index" "$fn" "${args[index]}" > "$scratch/out-$index" 2>&1 &
      pids+=("$!")
    done
    for ((index = start; index < start + ${#pids[@]}; index++)); do
      wait "${pids[index - start]}" || failed=1
      cat "$scratch/out-$index"
    done
  done
  return "$failed"
}

# Sensitivity: each mutant breaks one rule the protocol's safety rests on,
# and the scenarios of some instance must catch every one. A check that
# passes on a broken spec checks nothing.
#
# Usage: check_mutants SPEC INSTANCE... with the global array `mutants`
# holding "name|Perl substitution that breaks the rule".
check_mutants() {
  mutant_spec="$1"
  shift
  mutant_instances=("$@")
  side_by_side check_mutant "${mutants[@]}"
}

# One mutant of `check_mutants`, in a file of its own so that mutants can
# be checked side by side.
check_mutant() {
  local mutant="$1" main caught=no file
  file="$scratch/mutant-$side_index.qnt"
  step "mutant: ${mutant%%|*}"
  perl -0pe "${mutant#*|}" "$mutant_spec" > "$file"
  if cmp -s "$mutant_spec" "$file"; then
    echo "the substitution no longer matches the spec"
    return 1
  fi
  # It must still be a valid spec, or the scenarios fail for nothing.
  quint typecheck "$file" > /dev/null
  for main in "${mutant_instances[@]}"; do
    if ! quint test "${backend[@]}" --main "$main" "$file" > /dev/null 2>&1; then
      caught="$main"
      break
    fi
  done
  if [ "$caught" = no ]; then
    echo "no scenario catches it"
    return 1
  fi
  echo "caught by the scenarios of $caught"
}

# Random simulations of the instances, side by side, each checking the
# invariant `safety`.
#
# Usage: simulate SPEC INSTANCE...
simulate() {
  simulated_spec="$1"
  shift
  side_by_side simulate_one "$@"
}

simulate_one() {
  step "simulation of $1: safety"
  quint run "${backend[@]}" --main "$1" --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$simulated_spec"
}
