#!/usr/bin/env bash
# Runs in the job `fix` after the model and prints the step outputs: `patch`, the fixer's changes in base64,
# and `left`, what is not in it: {"too_large": bool, "paths": [changed files on blocked paths], "more": count}.
# Env: OUTCOME HEAD_SHA BASE_REF.
# The model may have written .git/config, .gitattributes and more, so git runs in a fresh repository.
set -euo pipefail
. "$(dirname "$0")/lib.sh"

if [ "${OUTCOME:-}" != success ]; then
  echo "::warning::The fixer did not finish; no patch is handed over." >&2
  exit 0
fi

[ -d .git ] && [ -n "${HEAD_SHA:-}" ] || { echo "::error::No .git directory or no reviewed commit." >&2; exit 1; }
objects="$PWD/.git/objects"

# Nothing of the model's .git is used but its objects: a fresh repository gets the reviewed commit and reads the objects as an alternate.
for v in $(compgen -e); do case $v in GIT_*) unset "$v" ;; esac; done
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_ATTR_NOSYSTEM=1
work=$PWD
fresh=$(mktemp -d)
git init -q "$fresh/repo"
export GIT_DIR="$fresh/repo/.git" GIT_WORK_TREE="$work"
echo "$objects" > "$GIT_DIR/objects/info/alternates"
g() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.attributesFile=/dev/null "$@"; }
g update-ref --no-deref HEAD "$HEAD_SHA"
g read-tree HEAD

g add -A -- .
g diff --cached --name-only -z --no-renames HEAD > "$fresh/all"

# A restored path differs from the reviewed commit without the fixer; only what also differs from the base branch is its change.
# Without a readable base branch every difference is reported.
declare -A from_base=()
ref="refs/remotes/origin/${BASE_REF:-}"
base=$({ cat "$work/.git/$ref" || awk -v r="$ref" '$2 == r { print $1 }' "$work/.git/packed-refs"; } 2> /dev/null | tr -d '\0' || true)
if [[ "$base" =~ ^[0-9a-f]{40}$ ]] && g diff --cached --name-only -z --no-renames "$base" -- "${restored[@]}" > "$fresh/from_base" 2> /dev/null; then
  while IFS= read -r -d '' name; do from_base["$name"]=1; done < "$fresh/from_base"
else
  base=
fi

# .claude-pr holds the action's copies of the restored files; one that differs from its original was edited.
fixer_changed() {
  local name=$1 entry copy
  case "$name" in
    .claude-pr/*)
      entry=$(g ls-tree HEAD -- "${name#.claude-pr/}")
      copy=$(g rev-parse -q --verify ":0:$name") || return 1
      [[ "$entry" == 100* && "$entry" != *" $copy"$'\t'* ]]
      ;;
    *) ! restored_path "$name" || [ -z "$base" ] || [ -n "${from_base["$name"]+x}" ] ;;
  esac
}

: > "$fresh/blocked"
: > "$fresh/left"
while IFS= read -r -d '' name; do
  blocked_path "$name" || continue
  printf '%s\0' "$name" >> "$fresh/blocked"
  if fixer_changed "$name"; then printf '%s\0' "$name" >> "$fresh/left"; fi
done < "$fresh/all"
if [ -s "$fresh/blocked" ]; then
  GIT_LITERAL_PATHSPECS=1 g reset -q --pathspec-from-file="$fresh/blocked" --pathspec-file-nul HEAD
fi

patch=$(g diff --cached --binary --no-ext-diff --no-textconv --no-renames HEAD | base64 -w0)
too_large=false
# The push job gets the patch as an environment variable, and Linux allows 128 KiB for one.
if [ "${#patch}" -gt 120000 ]; then
  echo "::warning::The fixer's patch is too large to hand over." >&2
  patch=""
  too_large=true
fi
left=$(jq -Rsc --argjson too_large "$too_large" \
  'split("\u0000") | map(select(. != "")) | {too_large: $too_large, paths: (.[0:30] | map(.[0:300])), more: ([length - 30, 0] | max)}' < "$fresh/left")
printf 'patch=%s\nleft=%s\n' "$patch" "$left"
