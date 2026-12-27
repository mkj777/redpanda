#!/usr/bin/env bash
# Checks everything that runs without a mail server: scripts/check.sh [frontend|rust|web|docs]
#   frontend  app types, tests, build, copy
#   rust      format, clippy, tests
#   web       website types, build, Playwright, Lighthouse, copy
#   docs      only the copy check; needs nothing but node
# Without an argument all parts but web run, and all copy is checked; web needs its own packages and
# Chromium, so it only runs by name. The exit status is 1 when a check fails and 2 when a tool is missing.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2

die() { echo "check.sh: $1" >&2; exit 2; }
need() { command -v "$1" > /dev/null 2>&1 || die "$1 is missing: $2"; }

[ $# -le 1 ] || die "usage: scripts/check.sh [frontend|rust|web|docs]"
copy="" frontend=false rust=false web=false
case "${1:-}" in
  "") copy=all frontend=true rust=true ;;
  frontend) copy=app frontend=true ;;
  rust) rust=true ;;
  web) copy=web web=true ;;
  docs) copy=all ;;
  *) die "usage: scripts/check.sh [frontend|rust|web|docs]" ;;
esac

if [ -n "$copy" ]; then need node "install Node.js 24"; fi
if $frontend; then
  need pnpm "install pnpm 11"
  [ -x node_modules/.bin/tsc ] || die "the packages are missing: pnpm install"
fi
if $web; then
  need pnpm "install pnpm 11"
  [ -x web/node_modules/.bin/playwright ] || die "the website packages are missing: pnpm --dir web install"
fi
if $rust; then
  need cargo "install Rust from https://rustup.rs"
  cargo fmt --version > /dev/null 2>&1 || die "rustfmt is missing: rustup component add rustfmt"
  cargo clippy --version > /dev/null 2>&1 || die "clippy is missing: rustup component add clippy"
  # generate_context! expects the frontend output folder to exist.
  mkdir -p dist
fi

tmp=$(mktemp -d) || die "no temporary directory"
trap 'rm -rf "$tmp"' EXIT
trap 'kill $(jobs -p) 2> /dev/null; exit 130' INT TERM

in_tauri() { cd src-tauri && "$@"; }
check_web() {
  cd web && pnpm test --workers 4 && pnpm lighthouse
}

names=() pids=()
part() {
  local name=$1
  shift
  "$@" > "$tmp/${#names[@]}.log" 2>&1 &
  names+=("$name")
  pids+=($!)
}

if [ -n "$copy" ]; then part "copy" node scripts/check-copy.mjs "$copy"; fi
if $frontend; then
  part "typecheck" pnpm typecheck
  part "vitest" pnpm test
  part "vite build" pnpm exec vite build --outDir "$tmp/dist" --emptyOutDir
fi
if $rust; then
  part "cargo fmt" in_tauri cargo fmt --check
  part "cargo clippy" in_tauri cargo clippy --all-targets -- -D warnings
  part "cargo test" in_tauri cargo test
fi

failed=()
for i in "${!names[@]}"; do
  if wait "${pids[$i]}"; then result=ok; else result=FAILED; failed+=("${names[$i]}"); fi
  echo "== ${names[$i]}: $result"
  cat "$tmp/$i.log"
done

# Give mobile Lighthouse an idle machine after the app checks finish.
if $web; then
  if check_web; then
    names+=("website")
    echo "== website: ok"
  else
    failed+=("website")
    echo "== website: FAILED"
  fi
fi

echo
if [ ${#failed[@]} -eq 0 ]; then echo "check.sh: all ${#names[@]} checks passed"; exit 0; fi
printf 'check.sh: failed: %s\n' "${failed[@]}"
exit 1
