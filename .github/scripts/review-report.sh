#!/usr/bin/env bash
# Runs in the job `report`: comments on the pull request that the review, or the fixer after it, did not run, and why.
# Env: RESULT (of the job `review`), REASON LIMIT RESET (of review-reason.sh), LABEL, PR, GITHUB_REPOSITORY, RUN_URL.
set -euo pipefail

restart="Only the user starts it again, by setting the label \`$LABEL\` on this pull request."
say() {
  gh pr comment "$PR" -R "$GITHUB_REPOSITORY" --body "$1"
  printf '%s\n' "$1" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
}

if [ "${RESULT:-}" = success ]; then
  say "No fixer ran: the repository secret FIXER_TOKEN is not set. The review findings are open."
  exit 0
fi

case "${REASON:-}" in
  limit)
    why="the ${LIMIT:+$LIMIT }Claude limit is used up."
    if [ -n "${RESET:-}" ]; then why+=" It is free again from $RESET."; else why+=" When it is free again is not known."; fi
    ;;
  no-token) why="the repository secret CLAUDE_CODE_OAUTH_TOKEN is not set." ;;
  auth) why="Claude refused the sign-in with CLAUDE_CODE_OAUTH_TOKEN." ;;
  api) why="the Claude API was overloaded or had an error." ;;
  turns) why="it reached its highest number of turns without a result." ;;
  no-log) why="Claude did not start or was stopped, for example by the time limit of the step. Whether the Claude limit is used up is not known." ;;
  invalid-result) why="its result was not valid." ;;
  token-in-result) why="its result contained a token and was not published." ;;
  publish-failed) why="GitHub did not take its result." ;;
  *)
    if [ "${RESULT:-}" = cancelled ]; then why="it was cancelled or ran out of time."
    elif [ "${RESULT:-}" = skipped ]; then why="a step before it failed, Claude was not started."
    else why="the reason could not be determined. A full Claude limit is possible, but the log does not say so."; fi
    ;;
esac
say "The review did not run through: $why"$'\n\n'"$restart [Log of the run]($RUN_URL)"
