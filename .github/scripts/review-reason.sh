#!/usr/bin/env bash
# Runs in the job `review` when it failed and prints why as step outputs: `reason`, and for a full limit `limit` and `reset` if known.
# Env: KNOWN (the reason if a later step already knows it), LOG (the messages claude-code-action wrote, a JSON array).
# Only fixed words and strictly matched times leave this script, never text of the model.
set -uo pipefail

if [ -n "${KNOWN:-}" ]; then
  echo "reason=$KNOWN"
  exit 0
fi
if [ ! -s "${LOG:-}" ]; then
  echo "reason=no-log"
  exit 0
fi

jq -r '
  ([.[] | select(.type == "result")] | last // {}) as $result
  | ([.[] | select(.type == "assistant" and .error != null)] | last // {}) as $failed
  | ([.[] | select(.type == "rate_limit_event") | .rate_limit_info] | last // {}) as $info
  | [$result.result, ($failed.message.content[]? | .text?) | strings] as $texts
  | "^(You.ve (hit|reached) your |You.re out of (usage credits|extra usage))" as $full
  | ([$texts[] | select(test($full))] | first // "") as $text
  | ($info.status == "rejected" and ($failed.error == "rate_limit" or $result.api_error_status == 429)) as $rejected
  | if $result.is_error == false then "reason=unknown"
    elif $text != "" or $rejected then
      "reason=limit",
      "limit=" + (if ($info.rateLimitType // "" | startswith("seven_day")) or ($text | test("weekly limit")) then "weekly"
        elif $info.rateLimitType == "five_hour" or ($text | test("(5-hour|session) limit")) then "5-hour" else "" end),
      "reset=" + (if $rejected and ($info.resetsAt | type) == "number"
        then ($info.resetsAt | if . > 100000000000 then . / 1000 else . end | floor | strftime("%Y-%m-%d %H:%M UTC"))
        else ($text | capture("resets (?<at>[A-Za-z0-9][A-Za-z0-9:, ]{0,28}[A-Za-z0-9]( \\([A-Za-z_/+-]{1,40}\\))?)") | .at) // "" end)
    elif $result.subtype == "error_max_turns" then "reason=turns"
    elif $failed.error | IN("authentication_failed", "oauth_org_not_allowed", "account_on_hold", "verification_required", "billing_error") then "reason=auth"
    elif $failed.error | IN("overloaded", "server_error", "rate_limit") then "reason=api"
    else "reason=unknown" end
' "$LOG" 2> /dev/null || echo "reason=unknown"
