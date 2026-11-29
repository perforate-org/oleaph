#!/usr/bin/env bash
# The checks of attest.qnt, the attestations of crates/bft's state. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=attest.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: certificates, freshened ones, and ones a
  # faulty member's attestation counts in.
  step "scenarios of n4f1"
  quint test "${backend[@]}" --main n4f1 "$spec"

  mutants=(
    "f signatures|s/pure val Need: int = F \+ 1/pure val Need: int = F/"
    "any root counts|s/k\.height == own and k\.root == truth\(own\)/k.height == own/"
    "a client takes f|s/vouched\(h, root\)\.size\(\) >= Need implies/vouched(h, root).size() >= F implies/"
  )
  check_mutants "$spec" n4f1

  step "simulation of n4f1: safety"
  quint run "${backend[@]}" --main n4f1 --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"
fi

if runs verify; then
  step "model checking of n4f1: safety in every run of $depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
