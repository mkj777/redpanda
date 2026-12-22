#!/usr/bin/env bash
# Runs in the job `start`, without a model: decides whether a review runs and on which commit.
# Prints the step outputs `run`, `head`, `fixer` and, if a review that was due cannot run, `reason`.
# Env: MANUAL (true for the label), LABEL, ACTOR (who set it), HAS_TOKEN, HAS_FIXER, PR, GITHUB_REPOSITORY.
set -euo pipefail

skip() {
  echo "$1" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
  echo "run=false"
  exit 0
}

if [ "${MANUAL:-}" = true ]; then
  gh api -X DELETE "repos/$GITHUB_REPOSITORY/issues/$PR/labels/$LABEL" > /dev/null 2>&1 \
    || echo "::warning title=claude-review::The label $LABEL could not be removed; remove it before setting it again." >&2
  permission=$(gh api "repos/$GITHUB_REPOSITORY/collaborators/$ACTOR/permission" --jq .permission 2> /dev/null) || permission=
  case "$permission" in
    admin | write) ;;
    *) skip "The label was set by someone without write access; no review." ;;
  esac
else
  reviews=$(gh api --paginate "repos/$GITHUB_REPOSITORY/pulls/$PR/reviews" \
    --jq '.[] | select(.user.login == "github-actions[bot]" and ((.body // "") | contains("<!-- claude-review -->"))) | .id')
  [ -z "$reviews" ] || skip "This pull request was reviewed already; no second review."
fi

if [ "${HAS_TOKEN:-}" != true ]; then
  echo "reason=no-token"
  skip "CLAUDE_CODE_OAUTH_TOKEN is not set, no review."
fi

head=$(gh api "repos/$GITHUB_REPOSITORY/pulls/$PR" --jq .head.sha)
[[ "$head" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::The head commit of the pull request is unknown." >&2; exit 1; }
printf 'run=true\nhead=%s\nfixer=%s\n' "$head" "${HAS_FIXER:-false}"
