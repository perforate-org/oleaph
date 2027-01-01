# Shared by every spec's check.sh: the run sizes, the evaluator, and the
# sensitivity check. Sourced, not run.
#
# QUINT_SAMPLES  random runs per simulation          (default 2000)
# QUINT_STEPS    steps per random run                (default 40)
# QUINT_SCENARIO_SAMPLES  runs of each scenario (`quint test`)
#                                                    (default 10000)
# QUINT_DEPTH    steps the model checker explores    (default 3)
# QUINT_TRACES   runs of each instance replayed against the code
#                                                    (default 100)
# QUINT_TRACE_STEPS  steps per replayed run          (default QUINT_STEPS)
# QUINT_TRACE_DIR    a new directory to write the replayed runs into, one
#                    subdirectory per spec, kept after the checks to look
#                    into a run the code did not follow
#                    (default a temporary one)
# QUINT_SHARD    I/N: of the instances a part runs, only those whose
#                position among them leaves I divided by N, so that CI
#                can run a long part as N jobs side by side
#                (default 0/1, all of them)

# Which checks run, the first argument of specs/check.sh: `all` (the
# default), `run` (the evaluator's: `mutants`, `simulate` and `replay`),
# `mutants` (typecheck, scenarios and the mutants they must catch),
# `simulate` (random simulations, and the witnesses that they reach the
# states worth checking), `replay` (trace validation), `verify`
# (Apalache's bounded model checking) or `inductive` (Apalache's checks
# of an inductive invariant, which take hours, so `all` leaves them out).
# CI runs `mutants`, `simulate`, `replay` and `verify` as jobs of their
# own: on a pull request, those its change concerns (specs/parts.sh,
# specs/list.sh), and all of them on main; `replay` with many more and
# longer runs each night, and `inductive` one check to a job, after the
# merge and each night.
part="${1:-all}"
case "$part" in
  all | run | mutants | simulate | replay | verify | inductive) ;;
  *)
    echo "usage: specs/check.sh [all | run | mutants | simulate | replay | verify | inductive [CHECK]]" >&2
    exit 2
    ;;
esac
# Whether the checks of PART run.
runs() {
  case "$1" in
    mutants | simulate | replay) [ "$part" = all ] || [ "$part" = run ] || [ "$part" = "$1" ] ;;
    inductive) [ "$part" = inductive ] ;;
    *) [ "$part" = all ] || [ "$part" = "$1" ] ;;
  esac
}

shard="${QUINT_SHARD:-0/1}"
shard_index="${shard%/*}"
shard_count="${shard#*/}"
# Whether the shard runs the instance at POSITION among a part's.
mine() { [ $(($1 % shard_count)) -eq "$shard_index" ]; }

samples="${QUINT_SAMPLES:-2000}"
steps="${QUINT_STEPS:-40}"
depth="${QUINT_DEPTH:-3}"
traces="${QUINT_TRACES:-100}"
trace_steps="${QUINT_TRACE_STEPS:-$steps}"
scenario_samples="${QUINT_SCENARIO_SAMPLES:-10000}"
# The TypeScript evaluator ships with quint; the Rust one is fetched from
# GitHub's API on first use, which CI runners may be rate-limited on.
backend=(--backend typescript --verbosity 1)

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
# check.sh runs in its spec's directory.
replayed="${QUINT_TRACE_DIR:-$scratch}/$(basename "$PWD")"

step() { printf '\n== %s\n' "$*"; }

# Runs FUNCTION on each ARG in the background, as many at once as there
# are cores (quint keeps one busy): a new one starts as soon as one ends,
# so a long one holds up no others. Prints each one's output in the order
# given, as soon as it and every one before it are done. Fails if any of
# them failed. Polls with `kill -0` rather than `wait -n`, which macOS's
# bash 3.2 lacks. FUNCTION finds its position among the ARGs in
# `side_index`.
#
# Usage: side_by_side FUNCTION ARG...
side_by_side() {
  local fn="$1" cores next=0 printed=0 running=0 index failed=0
  shift
  local -a args=("$@") pids done
  cores="$(getconf _NPROCESSORS_ONLN 2> /dev/null || echo 2)"
  while [ "$printed" -lt "${#args[@]}" ]; do
    while [ "$running" -lt "$cores" ] && [ "$next" -lt "${#args[@]}" ]; do
      side_index="$next" "$fn" "${args[next]}" > "$scratch/out-$next" 2>&1 &
      pids[next]="$!"
      done[next]=no
      next=$((next + 1))
      running=$((running + 1))
    done
    for ((index = printed; index < next; index++)); do
      if [ "${done[index]}" = no ] && ! kill -0 "${pids[index]}" 2> /dev/null; then
        wait "${pids[index]}" || failed=1
        done[index]=yes
        running=$((running - 1))
      fi
    done
    while [ "$printed" -lt "$next" ] && [ "${done[printed]}" = yes ]; do
      cat "$scratch/out-$printed"
      printed=$((printed + 1))
    done
    if [ "$printed" -lt "${#args[@]}" ]; then
      sleep 1
    fi
  done
  return "$failed"
}

# Sensitivity: each mutant breaks one rule the protocol's safety rests on,
# and the scenarios of some instance must catch every one. A check that
# passes on a broken spec checks nothing.
#
# Usage: check_mutants SPEC INSTANCE... with the global array `mutants`
# holding "name|Perl substitution that breaks the rule". It checks those of the
# shard.
check_mutants() {
  mutant_spec="$1"
  shift
  mutant_instances=("$@")
  local -a kept=()
  local position
  for position in "${!mutants[@]}"; do
    if mine "$position"; then
      kept+=("${mutants[position]}")
    fi
  done
  side_by_side check_mutant "${kept[@]}"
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
    if ! quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$file" > /dev/null 2>&1; then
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

# Random simulations of the instances (those of the shard), side by
# side, each checking the invariant `safety`.
#
# Usage: simulate SPEC INSTANCE...
simulate() {
  simulated_spec="$1"
  shift
  local -a kept=()
  local position=0 instance
  for instance in "$@"; do
    if mine "$position"; then
      kept+=("$instance")
    fi
    position=$((position + 1))
  done
  if [ "${#kept[@]}" -gt 0 ]; then
    side_by_side simulate_one "${kept[@]}"
  fi
}

# Whether a run reaches a state worth checking, which its witness, an
# invariant, rules out. It first runs from SEED, a run known to reach it, so
# that it takes seconds: at random, one can take longer than CI waits, or
# none comes. Only if that run no longer does, after a change to the model,
# does it look at random, in up to SAMPLES runs, and prints the seed to put
# in place of SEED.
#
# Usage: reaches WITNESS SEED SAMPLES OPTION... SPEC
reaches() {
  local witness="$1" seed="$2" most="$3" found
  shift 3
  local -a run=(quint run "${backend[@]}" --invariant "$witness" "$@")
  if ! "${run[@]}" --seed "$seed" --max-samples 1 > /dev/null 2>&1; then
    echo "the run from seed $seed reaches it"
    return 0
  fi
  echo "the run from seed $seed no longer reaches it: looking at random"
  if found="$("${run[@]}" --max-samples "$most" 2>&1)"; then
    echo "no run reached it"
    return 1
  fi
  grep -- --seed <<< "$found"
}

# Writes QUINT_TRACES random runs of each instance, of QUINT_TRACE_STEPS
# steps, with the action and choices of every step, into
# $replayed/INSTANCE-N.itf.json, for the code to replay.
#
# A spec whose random runs of `step` seldom reach the states worth
# replaying sets record_step to an action whose runs are runs of `step`,
# and record_init to an action that starts them further on (one whose
# states the code can be brought to). Runs of an instance from a second
# such state take a record_name of their own in place of INSTANCE.
#
# Usage: record_traces SPEC INSTANCE...
record_traces() {
  recorded_spec="$1"
  shift
  mkdir -p "$replayed"
  side_by_side record_one "$@"
}

# Twenty-five runs to a `quint run` at most: it holds the runs it writes in
# memory, and a hundred of registry's 80 steps exhaust node's heap (4 GiB;
# twenty-five take 1.3).
record_one() {
  local left="$traces" batch=0 n
  while [ "$left" -gt 0 ]; do
    n=$((left < 25 ? left : 25))
    quint run "${backend[@]}" --main "$1" --init "${record_init:-init}" --step "${record_step:-step}" \
      --invariant safety --mbt \
      --max-samples "$n" --n-traces "$n" --max-steps "$trace_steps" \
      --out-itf "$replayed/${record_name:-$1}-$batch-{seq}.itf.json" "$recorded_spec" > /dev/null
    left=$((left - n))
    batch=$((batch + 1))
  done
}

simulate_one() {
  step "simulation of $1: safety"
  quint run "${backend[@]}" --main "$1" --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$simulated_spec"
}
