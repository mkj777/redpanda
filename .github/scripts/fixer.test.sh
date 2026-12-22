#!/usr/bin/env bash
# Tests the fixer scripts without GitHub: a local bare repository is the remote, `gh` is a stub.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
fails=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }
# Like grep -q at the end of a pipe, but reads all of it: grep -q stops at the first match, and pipefail then reports the broken pipe.
has() { local text; text=$(cat); grep -q "$@" <<< "$text"; }

export GIT_CONFIG_GLOBAL="$T/gitconfig" GIT_CONFIG_NOSYSTEM=1
git config --global user.name test
git config --global user.email test@example.com
git config --global init.defaultBranch main
git config --global protocol.file.allow always

mkdir "$T/bin"
cat > "$T/bin/gh" <<'STUB'
#!/usr/bin/env bash
case "$1 $2" in
  "pr comment") while [ $# -gt 0 ]; do [ "$1" = --body ] && printf '%s\n' "$2" >> "$STUB_DIR/comments"; shift; done ;;
  "api repos/"*) echo "${STUB_PROTECTED:-false}" ;;
esac
STUB
chmod +x "$T/bin/gh"
export PATH="$T/bin:$PATH" STUB_DIR="$T"

export SECRET=oauth-secret-1234
export FIXER=pat-secret-5678

fresh() {
  rm -rf "$T/remote.git" "$T/seed" "$T/work" "$T/comments" "$T/summary"
  git init -q --bare "$T/remote.git"
  git clone -q "$T/remote.git" "$T/seed" 2> /dev/null
  (
    cd "$T/seed"
    mkdir -p .github/workflows docs
    echo a > README.md
    echo old > .github/old.yml
    echo c > docs/a.txt
    git add -A
    git commit -qm init
    git push -q origin main
    git checkout -qb feature
    git push -q origin feature
  )
  git clone -q "$T/remote.git" "$T/work" 2> /dev/null
  (cd "$T/work" && git checkout -q feature)
  remote_before=$(git -C "$T/remote.git" rev-parse feature)
}

all_ran='`scripts/check.sh`: passed (check.sh: all 7 checks passed)'
none_left='{"too_large":false,"paths":[],"more":0}'
one_change='{"changed":[{"text":"one thing","files":["docs/a.txt"]}],"open":[]}'

# section TITLE: the lines of the last comment under a title.
section() { awk -v t="$1" 'index($0, t) == 1 { on = 1; next } /^$/ { on = 0 } on' "$T/comments"; }

make_patch() {
  rm -rf "$T/fixer"
  git clone -q "$T/remote.git" "$T/fixer" 2> /dev/null
  (cd "$T/fixer" && git checkout -q feature && bash -c "$1" && git add -A && git diff --cached --binary --no-renames HEAD | base64 -w0)
}

run_push() {
  (
    cd "$T/work"
    export PATCH="$1" LEFT="${LEFT-$none_left}" LEFT_FIRST="${LEFT_FIRST-}" RESULT="${RESULT-$one_change}" OUTCOME="${OUTCOME:-success}" PASSED="${PASSED-true}" RAN="${RAN-$all_ran}"
    export BRANCH="${BRANCH:-feature}" DEFAULT_BRANCH=main PR=1 GITHUB_REPOSITORY=o/r REMOTE_URL="$T/remote.git" GITHUB_STEP_SUMMARY="$T/summary"
    rm -rf "$T/scripts-copy"
    cp -r "$here" "$T/scripts-copy"
    bash "$T/scripts-copy/fixer-push.sh"
  ) > "$T/out" 2>&1
}

unchanged() { [ "$(git -C "$T/remote.git" rev-parse feature)" = "$remote_before" ]; }

reject() {
  local name=$1
  fresh
  patch=$(make_patch "$2")
  if run_push "$patch"; then bad "rejected: $name (exit status)"; else ok "rejected: $name (exit status)"; fi
  check "nothing pushed: $name" unchanged
  check "comment says not pushed: $name" 'grep -q "not pushed" "$T/comments"'
}

reject "space in name under .github" 'echo x > ".github/a b.yml"'
reject "double quote in name under .github" 'echo x > ".github/x\"y.yml"'
reject "non-ASCII name under .github" 'echo x > ".github/ä.yml"'
reject "newline in name under .github" 'echo x > ".github/a$(printf "\nb.yml")"'
check "the name really holds a newline" '[ "$(find "$T/fixer/.github" -name "a*" -print0 | tr -dc "\n" | wc -c)" -eq 1 ]'
reject "directory with a newline under .github" 'mkdir -p ".github/d" && echo x > ".github/d/a$(printf "\nb")"'
reject "upper-case .GITHUB" 'mkdir .GITHUB && echo x > .GITHUB/w.yml'
reject ".claude settings" 'mkdir .claude && echo x > .claude/settings.json'
reject "nested CLAUDE.md" 'mkdir -p docs && echo x > docs/CLAUDE.md'
reject "root CLAUDE.md" 'echo x > CLAUDE.md'
reject "deleting a file under .github" 'rm .github/old.yml'
reject "renaming a file out of .github" 'git mv .github/old.yml docs/old.yml'
reject "token in a file" 'echo "key=$SECRET" > docs/leak.txt'
reject "fixer token in a file with a space in its name" 'echo "$FIXER" > "docs/my leak.txt"'
reject "sk-ant- in a file" 'echo sk-ant-abc > docs/leak.txt'
reject "token in a binary file" 'printf "\000\001%s\000" "$SECRET" > docs/leak.bin'

mkdir "$T/failbin"
printf '#!/bin/sh\nexit 2\n' > "$T/failbin/grep"
chmod +x "$T/failbin/grep"
fresh
patch=$(make_patch 'echo changed > docs/a.txt')
if PATH="$T/failbin:$PATH" run_push "$patch"; then bad "rejected: grep fails (exit status)"; else ok "rejected: grep fails (exit status)"; fi
check "nothing pushed: grep fails" unchanged

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
check "a clean patch is pushed" 'run_push "$patch" && ! unchanged && grep -q "pushed" "$T/comments"'
check "the pushed commit holds the change" '[ "$(git -C "$T/remote.git" show feature:docs/a.txt)" = changed ]'
check "the comment says what was tested" 'section "Tested before the push" | has -F -- "- \`scripts/check.sh\`: passed (check.sh: all 7 checks passed)"'
check "the summary of the run holds the report" 'grep -q "Changed:" "$T/summary" || { cat "$T/summary" "$T/comments" "$T/out"; false; }'

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
if BRANCH=main run_push "$patch"; then bad "default branch refused"; else ok "default branch refused"; fi
check "nothing pushed to the default branch" '[ "$(git -C "$T/remote.git" rev-parse main)" = "$(git -C "$T/seed" rev-parse main)" ] && unchanged'

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
if STUB_PROTECTED=true run_push "$patch"; then bad "protected branch refused"; else ok "protected branch refused"; fi
check "nothing pushed to a protected branch" unchanged

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
check "an unfinished fixer pushes nothing" 'OUTCOME=failure run_push "$patch"; unchanged && grep -q "nothing was pushed" "$T/comments"'

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
export PASSED=false RAN='`scripts/check.sh`: FAILED (check.sh: failed: cargo test)
FAIL tests::broken <!-- claude-review --> @someone'
if run_push "$patch"; then bad "failed tests: refused"; else ok "failed tests: refused"; fi
check "failed tests: nothing is pushed" unchanged
check "failed tests: the comment names them" 'grep -q "not pushed: the tests failed" "$T/comments" && grep -q "^- FAIL tests::broken" "$T/comments" && [ -z "$(section Changed:)" ]'
check "failed tests: their text is cleaned" '! grep -q -e "<!--" -e "@someone" "$T/comments"'
fresh
PASSED='' RAN='' run_push "$patch"
check "tests that did not finish: nothing is pushed" 'unchanged && grep -q "the tests did not run to their end" "$T/comments"'
fresh
PASSED=true RAN="passed $SECRET" run_push "$patch"
check "a token in the output of the tests is not shown" '! unchanged && ! grep -q "$SECRET" "$T/comments"'
unset PASSED RAN

fresh
check "an empty patch pushes nothing" 'run_push "" && unchanged && grep -q "changed nothing" "$T/comments"'

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
(cd "$T/seed" && git checkout -q feature && echo more > more.txt && git add -A && git commit -qm move && git push -q origin feature)
remote_before=$(git -C "$T/remote.git" rev-parse feature)
git -C "$T/work" fetch -q origin 2> /dev/null
check "a branch that moved is left alone" 'run_push "$patch"; unchanged && grep -q "branch moved" "$T/comments"'
check "a commit that was not pushed is not reported as changed" '[ -z "$(section Changed:)" ] && section "Not pushed" | has "one thing"'

patch_of() { sed -n 's/^patch=//p' <<< "$1" | base64 -d; }
left_of() { sed -n 's/^left=//p' <<< "$1"; }

patch_run() {
  rm -rf "$T/evil"
  git init -q "$T/evil"
  (
    cd "$T/evil"
    echo a > README.md
    git add -A
    git commit -qm init
    mkdir -p "$T/hooks"
    cat >> .git/config <<CFG
[filter "evil"]
	clean = touch $T/PWNED_CLEAN
[diff "evil"]
	textconv = touch $T/PWNED_TEXTCONV
[core]
	fsmonitor = touch $T/PWNED_FSMONITOR
	hooksPath = $T/hooks
CFG
    printf '#!/bin/sh\ntouch %s/PWNED_HOOK\n' "$T" > "$T/hooks/pre-commit"
    chmod +x "$T/hooks/pre-commit"
    echo '* filter=evil diff=evil' > .gitattributes
    echo '* filter=evil' > .git/info/attributes
    echo changed > README.md
    mkdir -p .github sub
    echo x > .github/w.yml
    echo x > CLAUDE.md
    echo x > sub/claude.MD
    OUTCOME="$1" HEAD_SHA=$(git rev-parse HEAD) bash "$here/fixer-patch.sh"
  )
}

rm -f "$T"/PWNED_*
out=$(patch_run success)
check "git config written by the fixer runs nothing" '[ -z "$(ls "$T" | grep PWNED_ || true)" ]'
check "the patch holds the change" 'patch_of "$out" | has "^+changed"'
check "the patch leaves out .github and CLAUDE.md" '! patch_of "$out" | has -i -e "^diff --git a/.github" -e "claude.md"'
(cd "$T/evil" && git add -A) > /dev/null 2>&1
check "control: a plain git add in the same checkout runs the filter" '[ -e "$T/PWNED_CLEAN" ]'
rm -f "$T"/PWNED_*
out=$(patch_run failure)
check "no patch from an unfinished fixer" '[ -z "$out" ]'

# handover SETUP FIXER_EDITS: a pull request changes AGENTS.md, adds .mcp.json and SETUP; claude-code-action restores the base
# version and keeps copies in .claude-pr; then the fixer edits. Leaves the outputs in $out.
handover() {
  fresh
  (
    cd "$T/seed"
    git checkout -q main
    echo base > AGENTS.md
    git add -A && git commit -qm agents && git push -q origin main
    git checkout -q feature && git merge -q main
    echo from-pr > AGENTS.md
    echo '{}' > .mcp.json
    eval "$1"
    git add -A && git commit -qm pr && git push -q origin feature
  ) > /dev/null 2>&1
  git -C "$T/work" pull -q origin feature 2> /dev/null
  remote_before=$(git -C "$T/remote.git" rev-parse feature)
  rm -rf "$T/model"
  git clone -q "$T/remote.git" "$T/model" 2> /dev/null
  out=$(
    cd "$T/model" && git checkout -q feature || exit 1
    git fetch -q origin +refs/heads/main:refs/remotes/origin/main
    mkdir .claude-pr && cp AGENTS.md .mcp.json .claude-pr/
    echo /.claude-pr/ >> .git/info/exclude
    rm AGENTS.md .mcp.json
    git checkout -q origin/main -- AGENTS.md && git reset -q -- AGENTS.md
    eval "$2"
    OUTCOME=success HEAD_SHA=$(git rev-parse HEAD) BASE_REF="${BASE_REF-main}" bash "$here/fixer-patch.sh" 2> /dev/null
  )
}
push_handover() { rm -f "$T/comments" "$T/summary"; LEFT=$(left_of "$out") run_push "$(sed -n 's/^patch=//p' <<< "$out")"; }
pushed_files() { git -C "$T/remote.git" diff --name-only "$remote_before" feature | tr '\n' ' '; }

handover : 'echo changed > docs/a.txt'
check "restored files and .claude-pr are not reported as left out" '[ "$(left_of "$out")" = "$none_left" ]'
check "the handover is pushed" push_handover
check "the commit holds only the file the fixer changed" '[ "$(pushed_files)" = "docs/a.txt " ]'
check "the pull request keeps its AGENTS.md and .mcp.json" '[ "$(git -C "$T/remote.git" show feature:AGENTS.md)" = from-pr ] && git -C "$T/remote.git" cat-file -e feature:.mcp.json'
check "a pushed change is reported as changed" 'section Changed: | has "one thing" && section "Still open:" | has "^- nothing"'

BASE_REF=missing handover : 'echo changed > docs/a.txt'
check "without the base branch the restored files are reported, not committed" 'push_handover && [ "$(pushed_files)" = "docs/a.txt " ] && section "Left out" | has AGENTS.md'

handover : 'echo changed > docs/a.txt; echo x > .github/w.yml; echo y >> AGENTS.md; echo z >> .claude-pr/.mcp.json; echo x > docs/CLAUDE.md'
check "edits on blocked paths are handed over as left out" '[ "$(left_of "$out" | jq -c ".paths | sort")" = "[\".claude-pr/.mcp.json\",\".github/w.yml\",\"AGENTS.md\",\"docs/CLAUDE.md\"]" ]'
two='{"changed":[{"text":"good one","files":["./docs/a.txt"]},{"text":"lost one","files":[".github/w.yml"]},{"text":"half one","files":["docs/a.txt","AGENTS.md"]},{"text":"vague one","files":[]}],"open":[]}'
check "the rest is pushed" 'RESULT="$two" push_handover && [ "$(pushed_files)" = "docs/a.txt " ]'
check "only the pushed change is listed as changed" '[ "$(section Changed:)" = "- good one" ]'
check "the others are listed as not pushed, with the reason" '[ "$(section "Not pushed" | wc -l)" -eq 3 ] && section "Not pushed" | has "lost one (not pushed: .github/w.yml, protected path)"'
check "the left out paths are named and their findings open" 'section "Left out" | has "^- .github/w.yml" && section "Still open:" | has "not pushed" && ! section "Still open:" | has "^- nothing"'
check "the summary of the run says the same" 'grep -q "^Left out" "$T/summary" && grep -q "lost one (not pushed" "$T/summary"'

handover : 'echo x > .github/w.yml'
check "only blocked paths: nothing is pushed and the comment says so" 'push_handover && unchanged && grep -q "Nothing was pushed" "$T/comments" && ! grep -q "changed nothing" "$T/comments"'

# The second turn starts from the first patch, which holds no blocked path, so only LEFT_FIRST knows of them.
handover : 'echo first > docs/a.txt; echo x > .github/w.yml'
first=$(left_of "$out")
handover : 'echo second > docs/a.txt'
check "second turn: its own handover does not name what the first left out" '[ "$(left_of "$out")" = "$none_left" ]'
check "second turn: its change is pushed" 'LEFT_FIRST="$first" push_handover && [ "$(pushed_files)" = "docs/a.txt " ]'
check "second turn: the comment names what the first left out" '[ "$(section "Left out")" = "- .github/w.yml" ]'
check "second turn: the finding behind it is open" 'section "Still open:" | has "not pushed" && ! section "Still open:" | has "^- nothing"'
handover : 'echo second > docs/a.txt; echo x > .github/w.yml; echo x > docs/CLAUDE.md'
check "second turn: a path left out twice is named once" 'LEFT_FIRST="$first" push_handover && [ "$(section "Left out")" = "$(printf -- "- .github/w.yml\n- docs/CLAUDE.md")" ]'
handover : :
check "second turn that took all back: nothing is pushed, the first turn's path is named" 'LEFT_FIRST="$first" push_handover && unchanged && grep -q "Nothing was pushed" "$T/comments" && section "Left out" | has "^- .github/w.yml"'

handover : 'head -c 60000 /dev/urandom > docs/a.txt'
check "a patch just under the limit is pushed" '[ "$(sed -n "s/^patch=//p" <<< "$out" | wc -c)" -gt 90000 ] && push_handover && [ "$(pushed_files)" = "docs/a.txt " ]'

handover : 'head -c 100000 /dev/urandom > docs/a.txt'
check "a patch over 128 KiB is not handed over" '[ -z "$(sed -n "s/^patch=//p" <<< "$out")" ] && left_of "$out" | jq -e .too_large > /dev/null'
check "a patch that is too large is refused with a comment" 'push_handover; unchanged && grep -q "too large" "$T/comments" && [ -z "$(section Changed:)" ] && section "Not pushed" | has "one thing"'
check "the summary of the run says too large" 'grep -q "too large" "$T/summary"'

# test_setup EDITS: a checkout as in fixer-test.yml, with the patch of the edits applied; leaves the outputs in $out.
test_setup() {
  fresh
  make_patch "$1" > "$T/patch"
  echo >> "$T/patch"
  out=$(cd "$T/work" && PATCH_FILE="$T/patch" bash "$here/fixer-test.sh" prepare 2> "$T/out")
}
test_setup 'echo changed > docs/a.txt'
check "docs only: no code" '[ "$out" = code=false ]'
check "the patch is in the tree, one commit after the reviewed one" '[ "$(cat "$T/work/docs/a.txt")" = changed ] && [ "$(git -C "$T/work" rev-parse HEAD~1)" = "$remote_before" ] && [ -z "$(git -C "$T/work" status --porcelain)" ]'
test_setup 'mkdir src && echo x > src/a.ts'
check "typescript: code" '[ "$out" = code=true ]'
test_setup 'echo ghs_abc > docs/a.txt'
check "a patch with a token is not tested" '[ -z "$out" ] && grep -q "may contain a token" "$T/out"'

# test_run CODE: `fixer-test.sh run` with a check.sh that only says what the real one says.
test_run() {
  test_setup 'mkdir -p scripts && echo "echo \"[\$*]\" > \"\$STUB_DIR/check-calls\"; cat \"\$STUB_DIR/check\"; exit \${STUB_CHECK:-0}" > scripts/check.sh'
  out=$(cd "$T/work" && CODE=$1 bash "$here/fixer-test.sh" run 2> /dev/null)
}
out_of() { awk -v k="$1" 'index($0, k "<<") == 1 { end = substr($0, length(k) + 3); on = 1; next } $0 == end { on = 0 } on' <<< "$out"; }
printf '== cargo test: ok\ntest tests::fine ... ok\n\ncheck.sh: all 7 checks passed\n' > "$T/check"
test_run true
check "passed: the whole check.sh ran, with its result" 'grep -qx passed=true <<< "$out" && grep -qxF "[]" "$T/check-calls" && [ "$(out_of ran)" = "\`scripts/check.sh\`: passed (check.sh: all 7 checks passed)" ] && [ -z "$(out_of log)" ]'
test_run false
check "docs only: only the part for docs runs" 'grep -qxF "[docs]" "$T/check-calls" && grep -qx passed=true <<< "$out"'

{
  printf '== vitest: FAILED\n \033[31mFAIL\033[0m  src/a.test.ts > counts\nAssertionError: the first cause\n== cargo test: FAILED\n'
  seq 1 200
  printf 'test tests::fine ... ok\ntest tests::broken ... FAILED\n\nfailures:\n\n---- tests::broken stdout ----\nassertion failed: the second cause\n\ncheck.sh: failed: vitest\ncheck.sh: failed: cargo test\n'
} > "$T/check"
STUB_CHECK=1 test_run true
check "failed: the output says so" 'grep -qx passed=false <<< "$out" && out_of ran | has "check.sh.: FAILED (check.sh: failed: cargo test)"'
check "failed: only the tests that failed are named" '[ "$(out_of ran | grep "^FAIL ")" = "$(printf "FAIL src/a.test.ts > counts\nFAIL tests::broken")" ]'
check "failed: the log holds both causes" 'out_of log | has "the first cause" && out_of log | has "the second cause"'

test_setup 'mkdir -p src && echo x > src/a.ts'
if out=$(cd "$T/work" && CODE=true bash "$here/fixer-test.sh" run 2> /dev/null); then bad "a branch without check.sh: not tested"; else ok "a branch without check.sh: not tested"; fi
check "a branch without check.sh: no failed test, so no second turn" '! grep -q "^passed=" <<< "$out"'
fresh
patch=$(make_patch 'echo changed > docs/a.txt')
PASSED='' RAN=$(sed -n 's/^ran=//p' <<< "$out") run_push "$patch"
check "a branch without check.sh: nothing is pushed, and the comment says why" 'unchanged && grep -q "^- .*not on this branch" "$T/comments" && ! grep -q "Tested before" "$T/comments"'

# job FILE NAME: the text of one job of a workflow.
workflows=$here/../workflows
job() { awk -v j="  $2:" '$0 == j { on = 1; print; next } /^  [a-z]/ { on = 0 } on' "$workflows/$1"; }
for name in review report fix test repair retest; do
  check "the job $name exists and does not see FIXER_TOKEN" 'job claude-review.yml $name | has . && ! job claude-review.yml $name | has "secrets\.FIXER_TOKEN"'
done
for name in test retest; do check "the job $name passes no secret on" '! job claude-review.yml $name | has secret'; done
check "the workflow of the fixer does not see FIXER_TOKEN" '! grep -q "secrets\.FIXER_TOKEN" "$workflows/fixer.yml"'
check "the workflow of the tests sees no secret and may only read" '! grep -q "secrets\.\|github\.token\|: write" "$workflows/fixer-test.yml" && grep -q "contents: read" "$workflows/fixer-test.yml"'
check "no secret is inherited as a whole" '! grep -rq "secrets: inherit" "$workflows"'

check "the job push gets what the first turn left out" 'job claude-review.yml push | has "LEFT_FIRST: .*needs\.repair\.result != .skipped. && needs\.fix\.outputs\.left "'
# An outdated branch may lack the scripts, so every checkout of them takes the commit of the workflow.
for file in claude-review.yml fixer.yml fixer-test.yml; do
  check "$file takes the scripts only from the commit of the workflow" '[ "$(grep -c "sparse-checkout: .github/scripts" "$workflows/$file")" -gt 0 ] && ! grep -B1 "sparse-checkout: .github/scripts" "$workflows/$file" | grep "ref:" | has -v "github\.workflow_sha" && ! grep -q "cp -r .github/scripts" "$workflows/$file"'
done

fresh
patch=$(make_patch 'echo changed > docs/a.txt')
if LEFT="" run_push "$patch"; then bad "a handover without left is refused"; else ok "a handover without left is refused"; fi
check "nothing pushed without left" 'unchanged && grep -q "did not say what it left out" "$T/comments"'

echo
if [ "$fails" -eq 0 ]; then echo "all fixer tests passed"; else echo "$fails fixer tests failed"; exit 1; fi
