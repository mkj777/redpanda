#!/usr/bin/env bash
# Prints what the fixer reported, cleaned like every text of the model, checked against what was pushed.
# Env: RESULT OUTCOME, LEFT (the output `left` of fixer-patch.sh), PUSHED (a file with the pushed names, NUL-separated; none if nothing was pushed).
set -uo pipefail
. "$(dirname "$0")/lib.sh"

if [ "${OUTCOME:-}" != success ] || [ -z "${RESULT:-}" ]; then
  echo "The fixer did not finish; treat every finding as open."
  exit 0
fi
if ! jq -e '(.changed | type == "array" and all(.[]; (.text | type == "string") and (.files | type == "array" and all(.[]; type == "string"))))
  and (.open | type == "array" and all(.[]; type == "string"))' <<< "$RESULT" > /dev/null 2>&1; then
  echo "The fixer's result is not valid; treat every finding as open."
  exit 0
fi
if unsafe <<< "$RESULT${LEFT:-}"; then
  echo "The fixer's result is not shown, as it may contain a token; treat every finding as open."
  exit 0
fi

# A change counts as pushed only if every file it names is in the commit.
jq -r --arg root "${GITHUB_WORKSPACE:-}/" --argjson left "${LEFT:-null}" --rawfile pushed "${PUSHED:-/dev/null}" '
  def flat: gsub("\\s+"; " ");
  def section($title; $lines): if ($lines | length) > 0 then $title, ($lines[] | "- " + flat), "" else empty end;
  ($left.paths // []) as $blocked
  | ($pushed | split("\u0000")) as $names
  | [.changed[] | (.files | map(ltrimstr($root) | ltrimstr("./"))) as $files | {text, files: $files, missing: ($files - $names)}] as $all
  | [$all[] | select(.files != [] and .missing == [])] as $done
  | ($all - $done) as $lost
  | section("Changed:"; [$done[].text]),
    section("Not pushed or only in part, the findings are open:"; [$lost[] | .text[0:300] + " ("
      + (if .files == [] then "names no file"
         else "not pushed: " + ([.missing[] | . as $f | $f + (if $blocked | index([$f]) then ", protected path" else "" end)] | join("; ") | .[0:180]) end) + ")"]),
    section("Left out, as the fixer may not change these paths:"; [$blocked[]] + (if ($left.more // 0) > 0 then ["\($left.more) more"] else [] end)),
    section("Still open:"; .open
      + (if $lost != [] or $blocked != [] then ["the findings behind every change that was not pushed"] else [] end)
      | if . == [] then ["nothing"] else . end)
' <<< "$RESULT" | clean
