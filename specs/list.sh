#!/usr/bin/env bash
# The specs, one for each directory with a check.sh, as a JSON array: CI
# checks each in a job of its own (`specs/<spec>/check.sh`), side by side.
set -euo pipefail
cd "$(dirname "$0")"
separator=''
printf '['
for check in */check.sh; do
  printf '%s"%s"' "$separator" "${check%/check.sh}"
  separator=','
done
printf ']\n'
