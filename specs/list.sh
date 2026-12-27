#!/usr/bin/env bash
# The specs, one for each directory with a check.sh, as a JSON array: CI
# checks each in a job of its own (`specs/<spec>/check.sh`), side by side.
#
# Usage: specs/list.sh [BASE [PATH...]]
#
# With BASE, a git revision, only the specs whose directory changed since
# BASE. A change to anything else under specs/ (common.sh, this file), or
# to one of the PATHs, relative to the repository's root, counts for every
# spec. A change to Markdown counts for none.
set -euo pipefail
cd "$(dirname "$0")/.."
changed=()
if [ $# -gt 0 ]; then
  base="$1"
  shift
  while IFS= read -r path; do
    changed+=("$path")
  done < <(git diff --name-only "$base...HEAD" -- specs "$@")
fi

# Whether a change since BASE concerns SPEC.
concerns() {
  local path
  for path in ${changed[@]+"${changed[@]}"}; do
    case "$path" in
      specs/*.md) ;;
      "specs/$1/"*) return 0 ;;
      specs/*/*) ;;
      *) return 0 ;;
    esac
  done
  return 1
}

separator=''
printf '['
for check in specs/*/check.sh; do
  spec="${check#specs/}"
  spec="${spec%/check.sh}"
  if [ -z "${base:-}" ] || concerns "$spec"; then
    printf '%s"%s"' "$separator" "$spec"
    separator=','
  fi
done
printf ']\n'
