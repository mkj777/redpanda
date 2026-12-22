#!/usr/bin/env bash
# Tests when a review starts and what is said when it does not run through, without GitHub: `gh` is a stub.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
fails=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }

mkdir "$T/bin"
cat > "$T/bin/gh" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$STUB_DIR/calls"
case "$*" in
  "pr comment"*) while [ $# -gt 0 ]; do [ "$1" = --body ] && printf '%s\n' "$2" > "$STUB_DIR/comment"; shift; done ;;
  *"/labels/"*) exit "${STUB_LABEL:-0}" ;;
  *"/permission "*) [ -n "${STUB_PERMISSION:-}" ] && echo "$STUB_PERMISSION" ;;
  *"/reviews "*) [ "${STUB_REVIEWS:-}" != error ] || exit 1; printf '%s' "${STUB_REVIEWS:-}" ;;
  *"/pulls/7 "*) echo "${STUB_HEAD-0123456789abcdef0123456789abcdef01234567}" ;;
esac
STUB
chmod +x "$T/bin/gh"
export PATH="$T/bin:$PATH" STUB_DIR="$T" GITHUB_REPOSITORY=o/r PR=7 LABEL=review-again GITHUB_STEP_SUMMARY="$T/summary" RUN_URL=https://example.com/run

start() { rm -f "$T/calls"; out=$(MANUAL=$1 ACTOR=someone HAS_TOKEN="${HAS_TOKEN-true}" HAS_FIXER=true bash "$here/review-start.sh" 2> "$T/err"); }
runs() { grep -qx run=true <<< "$out"; }

start false
check "the first review runs by itself, on the current head" 'runs && grep -qx head=0123456789abcdef0123456789abcdef01234567 <<< "$out" && grep -qx fixer=true <<< "$out"'
STUB_REVIEWS=123 start false
check "a reviewed pull request gets no second review by itself" '[ "$out" = run=false ]'
STUB_REVIEWS=error start false
check "if the earlier reviews are unknown, none starts" '! runs'
STUB_REVIEWS=123 STUB_PERMISSION=admin start true
check "the label starts one on a reviewed pull request" runs
check "the label is taken off again" 'grep -q "DELETE repos/o/r/issues/7/labels/review-again" "$T/calls"'
STUB_LABEL=1 STUB_PERMISSION=write start true
check "a label that stays does not stop the review" 'runs && grep -q "could not be removed" "$T/err"'
for permission in read none ""; do
  STUB_PERMISSION=$permission start true
  check "the label of someone with the permission '$permission' starts none" '[ "$out" = run=false ]'
done
HAS_TOKEN=false start false
check "without the token none runs, and the reason is handed on" '[ "$out" = "$(printf "reason=no-token\nrun=false")" ]'
STUB_HEAD=null start false
check "without a head commit none runs" '! runs'

# comment LOG [RESULT]: the comment for a run that left these messages, through both scripts.
comment() {
  printf '%s' "$1" > "$T/log"
  rm -f "$T/comment"
  outputs=$(KNOWN="${KNOWN:-}" LOG="$T/log" bash "$here/review-reason.sh")
  get() { sed -n "s/^$1=//p" <<< "$outputs"; }
  RESULT="${2:-failure}" REASON=$(get reason) LIMIT=$(get limit) RESET=$(get reset) bash "$here/review-report.sh"
}
says() { grep -qF -- "$1" "$T/comment"; }
init='{"type":"system","subtype":"init"}'
failed='{"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"TEXT"}]}},{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"num_turns":1,"result":"TEXT"}'
rejected='{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798002000,"rateLimitType":"five_hour"}}'

comment "[$init,$rejected,${failed//TEXT/"You've hit your session limit · resets 5am (UTC)"}]"
check "full limit: the comment names it and when it ends" 'says "The review did not run through: the 5-hour Claude limit is used up. It is free again from 2026-12-23 05:00 UTC."'
check "full limit: the comment says how to start again, and where the log is" 'says "Only the user starts it again, by setting the label \`review-again\`" && says "(https://example.com/run)"'
comment "[$init,${failed//TEXT/"You've hit your weekly limit · resets Dec 27, 2am (Europe/Berlin)"}]"
check "full limit, only the text: its time is taken over" 'says "the weekly Claude limit is used up. It is free again from Dec 27, 2am (Europe/Berlin)."'
comment "[$init,${failed//TEXT/"You've hit your limit"}]"
check "full limit without a time: the comment says that it is not known" 'says "the Claude limit is used up. When it is free again is not known."'
comment "[$init,${failed//TEXT/"You've hit your limit · resets <!-- claude-review --> @someone"}]"
check "only a time is taken over from the text" 'says "is not known" && ! says "@" && ! says "<!--"'
comment "[$init,${failed//TEXT/API Error: Rate limited}]"
check "a short rate limit of the API is not called a full limit" 'says "the Claude API was overloaded" && ! says "limit is used up"'
comment "[$init,{\"type\":\"assistant\",\"error\":\"authentication_failed\",\"message\":{\"content\":[]}},{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"Invalid token\"}]"
check "another error: a refused sign-in" 'says "Claude refused the sign-in" && ! says "limit is used up"'
comment "[$init,{\"type\":\"result\",\"subtype\":\"error_max_turns\",\"is_error\":true}]"
check "another error: too many turns" 'says "highest number of turns"'
comment "[$init,{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"something else\"}]"
check "an unknown error is called unknown" 'says "the reason could not be determined. A full Claude limit is possible, but the log does not say so." && ! says "something else"'
comment "[$init,{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"allowed_warning\",\"resetsAt\":1798002000}},{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"You've hit your limit\"}]"
check "a text about limits in a run without an error is no full limit" '! says "is used up"'
comment "not json"
check "an unreadable log is an unknown reason" 'says "could not be determined"'
comment ""
check "no log: started or not is open" 'says "Claude did not start or was stopped"'
comment "[]" cancelled
check "a cancelled review" 'says "it was cancelled or ran out of time"'
KNOWN=token-in-result comment "[]"
check "a reason that is known already" 'says "contained a token"'
REASON='' RESULT=skipped bash "$here/review-report.sh"
check "the job before the review failed" 'says "a step before it failed"'
REASON=no-token RESULT=skipped bash "$here/review-report.sh"
check "no token" 'says "CLAUDE_CODE_OAUTH_TOKEN is not set"'
REASON='' RESULT=success bash "$here/review-report.sh"
check "a review with findings and no fixer" 'says "No fixer ran"'

echo
if [ "$fails" -eq 0 ]; then echo "all review tests passed"; else echo "$fails review tests failed"; exit 1; fi
