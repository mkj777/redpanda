#!/usr/bin/env bash
# Runs in the job `push`, on a fresh runner without the model, in a checkout of the reviewed commit.
# Applies the fixer's patch, refuses it on anything doubtful, and only then commits and pushes it.
# Env: PATCH LEFT RESULT OUTCOME, LEFT_FIRST (the first turn's LEFT if there was a second one), PASSED RAN (of fixer-test.sh for exactly this patch), SECRET FIXER BRANCH DEFAULT_BRANCH PR GITHUB_REPOSITORY; REMOTE_URL only in tests.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"
g() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"; }

say() {
  gh pr comment "$PR" -R "$GITHUB_REPOSITORY" --body "$1"
  printf '### Fixer\n\n%s\n' "$1" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
}
report() { PUSHED="${1:-}" LEFT="$LEFT" OUTCOME="$OUTCOME" RESULT="$RESULT" "$here/fixer-report.sh"; }
ran() {
  if unsafe <<< "$RAN"; then echo "- The output is not shown, as it may contain a token."; else clean <<< "$RAN" | head -n 30 | sed 's/^/- /'; fi
}
tests() {
  [ -n "${RAN:-}" ] || return 0
  printf 'Tested before the push, on Windows:\n%s\n\nThe tests against GreenMail did not run here; the CI runs them after the push. macOS code is not checked by either.\n\n' "$(ran)"
}
refuse() {
  say "The fixer's changes were not pushed: $1. The review findings are open."$'\n\n'"${2:+$2$'\n\n'}$(report)"
  exit 1
}

if [ -z "${SECRET:-}" ] || [ -z "${FIXER:-}" ]; then
  echo "::error::A token is missing; nothing was pushed."
  exit 1
fi

if [ "${OUTCOME:-}" != success ] || [ -z "${RESULT:-}" ]; then
  say "The fixer did not finish; nothing was pushed. Treat every finding as open."
  exit 0
fi

valid_left() { jq -e '(.too_large | type == "boolean") and (.paths | type == "array" and all(.[]; type == "string")) and (.more | type == "number")' <<< "$1" > /dev/null 2>&1; }
if ! valid_left "${LEFT:-}" || { [ -n "${LEFT_FIRST:-}" ] && ! valid_left "$LEFT_FIRST"; }; then
  LEFT=null
  refuse "the job fix did not say what it left out"
fi
# The second turn starts without what the first one left out, so its own LEFT does not name that.
if [ -n "${LEFT_FIRST:-}" ]; then
  LEFT=$(jq -c --argjson first "$LEFT_FIRST" '.paths = ($first.paths + .paths | unique) | .more += $first.more' <<< "$LEFT")
fi

[ -n "${BRANCH:-}" ] && [ -n "${DEFAULT_BRANCH:-}" ] && [ "$BRANCH" != "$DEFAULT_BRANCH" ] \
  && git check-ref-format --branch "$BRANCH" > /dev/null 2>&1 \
  || refuse "the branch is the default branch or has no valid name"
encoded=$(jq -rn --arg b "$BRANCH" '$b | @uri' | sed 's/%2F/\//g')
protected=$(gh api "repos/$GITHUB_REPOSITORY/branches/$encoded" --jq .protected 2> /dev/null) || protected=
[ "$protected" = false ] || refuse "the branch is protected or its state is unknown"

tmp=$(mktemp -d)
nothing() {
  if jq -e '.paths != []' <<< "$LEFT" > /dev/null; then
    say "Nothing was pushed: all that is left of the fixer's changes is on paths it may not change."$'\n\n'"$(report)"
  else
    say "The fixer changed nothing."$'\n\n'"$(report)"
  fi
  exit 0
}

if jq -e .too_large <<< "$LEFT" > /dev/null; then
  say "The fixer's changes were not pushed: the patch is too large to hand over. The review findings are open."$'\n\n'"$(report)"
  exit 0
fi
[ -n "${PATCH:-}" ] || nothing

base64 -d <<< "$PATCH" > "$tmp/fix.patch" || refuse "the patch is not readable"
g apply --index --binary "$tmp/fix.patch" > /dev/null 2>&1 || refuse "the patch does not apply to the reviewed commit"

g diff --cached --name-only -z --no-renames HEAD > "$tmp/all" || refuse "the changed files could not be listed"
g diff --cached --name-only -z --no-renames --diff-filter=d HEAD > "$tmp/kept" || refuse "the changed files could not be listed"
[ -s "$tmp/all" ] || nothing

while IFS= read -r -d '' name; do
  blocked_path "$name" && refuse "it changes a path the fixer may not change"
done < "$tmp/all"

unsafe < "$tmp/fix.patch" && refuse "the patch contains a token or could not be searched"
while IFS= read -r -d '' name; do
  g cat-file blob ":0:$name" > "$tmp/blob" 2> /dev/null || refuse "a changed file could not be read"
  unsafe < "$tmp/blob" && refuse "a changed file contains a token or could not be searched"
done < "$tmp/kept"

case "${PASSED:-}" in
  true) ;;
  false) refuse "the tests failed with them" "$(tests)" ;;
  *) refuse "the tests did not run to their end" "${RAN:+$(ran)}" ;;
esac

g -c user.name=claude-fixer -c user.email=noreply@anthropic.com commit -q -m "fix: address review findings" || refuse "the commit failed"
remote=${REMOTE_URL:-https://x-access-token:${FIXER}@github.com/${GITHUB_REPOSITORY}.git}
if g push "$remote" "HEAD:refs/heads/$BRANCH" > /dev/null 2>&1; then
  say "The fixer pushed $(g rev-parse --short HEAD)."$'\n\n'"$(tests)"$'\n\n'"$(report "$tmp/all")"
else
  say "The fixer's commit could not be pushed (the branch moved). Nothing changed on the pull request."$'\n\n'"$(report)"
fi
