#!/usr/bin/env bash
# Runs in fixer-test.yml, on a runner without any secret, as it builds and runs code of the pull request and of the fixer.
#   fixer-test.sh prepare  commits the patch from the file PATCH_FILE (base64) to the checkout and prints the output `code`
#   fixer-test.sh run      runs the tests that belong to the change and prints the outputs `passed`, `ran` and `log`
# Env of `run`: CODE.
set -uo pipefail
. "$(dirname "$0")/lib.sh"
tmp=$(mktemp -d)

prepare() {
  base64 -d < "$PATCH_FILE" > "$tmp/fix.patch" || { echo "::error::The patch is not readable." >&2; exit 1; }
  if unsafe < "$tmp/fix.patch"; then echo "::error::The patch may contain a token." >&2; exit 1; fi
  git apply --cached --binary "$tmp/fix.patch" >&2 \
    && git -c user.name=fixer -c user.email=noreply@anthropic.com -c core.hooksPath=/dev/null commit -q -m patch >&2 \
    && git reset -q --hard >&2 || { echo "::error::The patch does not apply." >&2; exit 1; }
  local name code=false
  while IFS= read -r -d '' name; do
    case "$name" in
      *.md | docs/*) ;;
      *) code=true ;;
    esac
  done < <(git diff --name-only -z --no-renames HEAD~1 HEAD)
  printf 'code=%s\n' "$code"
}

passed=true
# part TITLE PATTERN COMMAND...: runs it, notes the result and the last line of its output that matches PATTERN.
part() {
  local title=$1 pattern=$2 state=passed line
  shift 2
  if ! "$@" > "$tmp/raw" 2>&1; then state=FAILED passed=false; fi
  cat "$tmp/raw" >&2
  sed -e 's/\x1b\[[0-9;]*[A-Za-z]//g' -e 's/\r$//' "$tmp/raw" | cut -c1-300 > "$tmp/out"
  line=$(grep -E "$pattern" "$tmp/out" | tail -n 1 | sed -E 's/^ +//')
  echo "\`$title\`: $state${line:+ ($line)}" >> "$tmp/ran"
  [ "$state" = FAILED ] || return 0
  sed -nE 's/^test (.*) \.\.\. FAILED$/FAIL \1/p; s/^ *FAIL +/FAIL /p' "$tmp/out" | sort -u | head -n 10 >> "$tmp/ran"
  {
    echo "== $title"
    grep -n -m 1 -E '^error|: FAILED$|^ *FAIL ' "$tmp/out" | cut -d: -f1 | { read -r n && tail -n "+$n" "$tmp/out" | head -n 80; }
    echo "== the end of its output"
    tail -n 80 "$tmp/out"
  } | head -c 20000 >> "$tmp/log"
}

run() {
  # Not a failed test: a second turn of the fixer could not change it.
  if [ ! -f scripts/check.sh ]; then
    echo 'ran=`scripts/check.sh`: not on this branch, so nothing was tested. Update the branch from its base.'
    echo "::error::scripts/check.sh is missing on this branch." >&2
    exit 1
  fi
  : > "$tmp/ran"
  : > "$tmp/log"
  if [ "${CODE:-}" = true ]; then
    part "scripts/check.sh" '^check\.sh:' bash scripts/check.sh
  else
    part "scripts/check.sh docs" '^check\.sh:' bash scripts/check.sh docs
  fi
  local end="END_$RANDOM$RANDOM$RANDOM"
  echo "passed=$passed"
  printf 'ran<<%s\n%s\n%s\n' "$end" "$(cat "$tmp/ran")" "$end"
  printf 'log<<%s\n%s\n%s\n' "$end" "$(cat "$tmp/log")" "$end"
}

case "${1:-}" in
  prepare | run) "$1" ;;
  *) echo "usage: fixer-test.sh prepare|run" >&2; exit 2 ;;
esac
