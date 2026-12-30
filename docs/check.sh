#!/usr/bin/env bash
# Whether what these pages promise is still backed by the proofs, models and
# tests that promises.md names, as CI runs it (../.duvet/promises.py says
# how). `docs/check.sh --update` writes that page and the pins anew. Needs
# Python 3.11 or later and Duvet:
#
#     cargo install --locked duvet@"$(cat .duvet/version)"
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1
# What Duvet took from the pages of another branch.
rm -rf .duvet/requirements/docs
python3 .duvet/test_promises.py --quiet
python3 .duvet/promises.py "$@"
