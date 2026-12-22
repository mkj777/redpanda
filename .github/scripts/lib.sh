# Shared by the fixer scripts. Sourced, never run.

# Model text is data: no HTML comments (they could carry the review marker), no mentions, short lines.
clean() {
  sed -e ':a' -e 's/<!--//g; s/-->//g' -e 'ta' -e 's/@/@\xe2\x80\x8b/g' | cut -c1-500
}

# Reads stdin. Succeeds when it contains a token, and also when grep itself fails: the answer is "unsafe" unless grep says "nothing found".
unsafe() {
  local pat rc
  pat=$(mktemp)
  { [ -z "${SECRET:-}" ] || printf '%s\n' "$SECRET"; [ -z "${FIXER:-}" ] || printf '%s\n' "$FIXER"; printf '%s\n' sk-ant- github_pat_ ghp_ ghs_; } > "$pat"
  grep -qF -f "$pat"
  rc=$?
  rm -f "$pat"
  [ "$rc" -ne 1 ]
}

# What claude-code-action puts back to the base branch before the model runs (SENSITIVE_PATHS in its restore-config.ts).
restored=(.claude .mcp.json .claude.json .gitmodules .ripgreprc CLAUDE.md CLAUDE.local.md AGENTS.md .husky)

restored_path() {
  local r
  for r in "${restored[@]}"; do
    case "$1" in "$r" | "$r"/*) return 0 ;; esac
  done
  return 1
}

# Paths the fixer never changes. Case-insensitive, one path per call, no globbing of the name.
blocked_path() {
  local p=${1,,} r
  case "$p" in
    .github | .github/* | .claude-pr | .claude-pr/* | */claude.md) return 0 ;;
  esac
  for r in "${restored[@],,}"; do
    case "$p" in "$r" | "$r"/*) return 0 ;; esac
  done
  return 1
}
