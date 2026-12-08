#!/usr/bin/env bash
# fj's content rules for change-aware CI (PLAT-986), and a check that the workflow gating still holds. The classifier is
# tested by scripts/ci-scope.test.sh and the content-unread guard runs beside it.
set -uo pipefail
cd "$(dirname "$0")/.."
fail=0
scope_of() { printf '%s\n' "$@" | CI_SCOPE_PATTERNS=.forgejo/ci-scope.patterns bash scripts/ci-scope.sh --files | sed -n 's/^scope=//p'; }
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: want $2 got $3"; fail=1; fi; }

expect "docs"                    content "$(scope_of docs/jq.md docs/faq.md)"
expect "changelog"               content "$(scope_of CHANGELOG.md)"
expect "contributing and policy" content "$(scope_of CONTRIBUTING.md SECURITY.md CLAUDE.md)"
expect "README is read by tests" full    "$(scope_of README.md)"
expect "rust"                    full    "$(scope_of src/cli/mod.rs)"
expect "test fixtures"           full    "$(scope_of tests/fixtures/a.json)"
expect "cargo"                   full    "$(scope_of Cargo.toml Cargo.lock)"
expect "scripts"                 full    "$(scope_of scripts/preflight.sh)"
expect "workflows"               full    "$(scope_of .forgejo/workflows/ci.yml)"
expect "skill doc under claude/" full    "$(scope_of claude/plugins/fj/skills/fj/SKILL.md)"
expect "docs plus rust"          full    "$(scope_of docs/jq.md src/main.rs)"

# Gating: every step of `check` after the classifier runs unless the classifier succeeded and said content; a failed
# classifier step continues, runs everything, and the last step fails the job. coverage and live-e2e skip on the job's
# scope output, which is 'full' unless the classifier succeeded, and still run when check failed with a failed classifier.
ci=.forgejo/workflows/ci.yml
after=$(awk '/^      - name: Classify the change$/{f=1;next} f&&/^  # Intent-precise coverage/{exit} f' "$ci")
gate="        if: \${{ steps.scope.outcome != 'success' || steps.scope.outputs.scope != 'content' }}"
final="        if: \${{ always() && (steps.scope.outcome == 'failure' || (steps.scope.outcome == 'success' && steps.scope.outputs.scope != 'content' && steps.scope.outputs.scope != 'full')) }}"
steps=$(printf '%s\n' "$after" | grep -c '^      - ')
# Cache steps add an event condition to the gate. Only these exact lines count, so a weakened condition is not "gated".
base="steps.scope.outcome != 'success' || steps.scope.outputs.scope != 'content'"
on_main="        if: \${{ ($base) && github.event_name == 'push' && github.ref == 'refs/heads/main' }}"
on_pr="        if: \${{ ($base) && github.event_name == 'pull_request' }}"
gated=$(printf '%s\n' "$after" | grep -cxF -e "$gate" -e "$on_main" -e "$on_pr")
ifs=$(printf '%s\n' "$after" | grep -c '^        if: ')
[ "$steps" -gt 1 ] && [ "$gated" = $((steps - 1)) ] && [ "$ifs" = "$steps" ] \
  || { echo "FAIL check: $gated of $steps steps after the classifier carry the gate ($ifs conditions)"; fail=1; }
printf '%s\n' "$after" | grep -A3 -x '      - name: Fail when classification failed' | grep -qxF "$final" \
  || { echo "FAIL check: no final step failing a failed classification"; fail=1; }
cls=$(awk '/^      - name: Classify the change$/{f=1;next} f&&/^      - /{exit} f' "$ci")
for t in scripts/ci-scope.test.sh scripts/ci-scope-fj.test.sh scripts/ci-content-unread.sh scripts/ci-scope.sh; do
  printf '%s\n' "$cls" | grep -qE "^ +bash $t\$" || { echo "FAIL check: $t must run inside the classifier step"; fail=1; }
done
printf '%s\n' "$cls" | grep -qx '            unset CI_EVENT CI_BASE_SHA CI_HEAD_SHA GITHUB_OUTPUT' \
  || { echo "FAIL check: the self-tests must run without the step's CI_* variables and GITHUB_OUTPUT"; fail=1; }
[ "$(grep -c 'bash scripts/ci-scope.test.sh' "$ci")" = 1 ] || { echo "FAIL check: classifier self-tests must run only in the classifier step"; fail=1; }
awk '/^      - name: Fail when classification failed$/{f=1;next} f&&/^      - |^  [a-z]/{exit} f' "$ci" | grep -qx '          exit 1' \
  || { echo "FAIL check: the final step does not exit 1"; fail=1; }
awk '/^      - name: Classify the change$/{f=1;next} f&&/^      - /{exit} f' "$ci" | grep -qx '        continue-on-error: true' \
  || { echo "FAIL check: the classifier step does not continue on error"; fail=1; }
grep -qxF "      scope: \${{ steps.scope.outcome == 'success' && steps.scope.outputs.scope || 'full' }}" "$ci" \
  || { echo "FAIL check: the job's scope output must fall back to full"; fail=1; }
grep -qxF "      classified: \${{ steps.scope.outcome == 'success' && (steps.scope.outputs.scope == 'content' || steps.scope.outputs.scope == 'full') && 'ok' || (steps.scope.outcome == 'failure' || steps.scope.outcome == 'success') && 'failed' || 'not-run' }}" "$ci" || { echo "FAIL check: the job must export the classifier outcome"; fail=1; }
[ "$(grep -cxF "    if: \${{ !cancelled() && (needs.check.result == 'success' || needs.check.outputs.classified == 'failed') && needs.check.outputs.scope != 'content' }}" "$ci")" = 2 ] || { echo "FAIL coverage and live-e2e must skip on needs.check.outputs.scope"; fail=1; }

# Tool cache wiring and the actual install scripts, with cargo and cached binaries replaced by fixtures.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/mock"
cat > "$tmp/mock/cargo" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$HOME/installs"
[ "${FAIL_INSTALL:-false}" != true ]
EOF
chmod +x "$tmp/mock/cargo"
for spec in 'cargo-audit 0.23.0 audit' 'cargo-llvm-cov 0.9.2 coverage'; do
  read -r tool version id <<< "$spec"
  for kind in main pr; do
    block=$(awk -v id="$id-cache-$kind" '/^      - name:/{f=0} $0 == "        id: " id {f=1} f' "$ci")
    case "$kind" in main) action='cache-action@v1' ;; pr) action='cache-action/restore@v1' ;; esac
    printf '%s\n' "$block" | grep -qF "rasterstate/$action" &&
      printf '%s\n' "$block" | grep -qF "path: ~/.cargo-tools/$tool" &&
      printf '%s\n' "$block" | grep -qF "key: $tool-$version-\${{ runner.os }}-\${{ runner.arch }}-act-22.04-rust-1.95.0" &&
      printf '%s\n' "$block" | grep -qF 'continue-on-error: true' \
      || { echo "FAIL $tool $kind cache wiring"; fail=1; }
    condition=$(awk -v id="$id-cache-$kind" '/^      - name:/{condition=""} /^        if:/{condition=$0} $0 == "        id: " id {print condition}' "$ci")
    case "$kind" in
      main) expected="github.event_name == 'push' && github.ref == 'refs/heads/main'" ;;
      pr) expected="github.event_name == 'pull_request'" ;;
    esac
    [[ "$condition" == *"$expected"* ]] || { echo "FAIL $tool $kind event condition"; fail=1; }
    printf '%s\n' "$block" | grep -q 'restore-keys:' && { echo "FAIL $tool $kind restore keys"; fail=1; }
  done
  install_block=$(awk -v name="      - name: install $tool" '$0 == name {f=1;next} f && /^      - / {exit} f' "$ci")
  for kind in main pr; do
    printf '%s\n' "$install_block" | grep -qF "steps.$id-cache-$kind.outcome == 'success' && steps.$id-cache-$kind.outputs.cache-hit == 'true'" \
      || { echo "FAIL $tool $kind must require a successful cache hit"; fail=1; }
  done
  script=$(awk -v name="      - name: install $tool" '$0 == name {f=1;next} f && /^      - / {exit} f && /^        run: \|/ {run=1;next} f && run && /^          / {sub(/^          /, ""); print}' "$ci")
  for state in hit miss missing wrong broken; do
    home="$tmp/$tool-$state"
    mkdir -p "$home/.cargo-tools/$tool/bin"
    binary="$home/.cargo-tools/$tool/bin/$tool"
    # The fixtures answer only the argument form the real binary accepts.
    guard=':'; [ "$tool" != cargo-llvm-cov ] || guard='[ "$1" = llvm-cov ] || exit 1'
    case "$state" in
      missing) ;;
      wrong) printf '#!/bin/sh\n%s\necho "%s 99.0"\n' "$guard" "$tool" > "$binary" ;;
      broken) printf '#!/bin/sh\n%s\necho "%s %s"\nexit 1\n' "$guard" "$tool" "$version" > "$binary" ;;
      *) printf '#!/bin/sh\n%s\necho "%s %s"\n' "$guard" "$tool" "$version" > "$binary" ;;
    esac
    [ ! -f "$binary" ] || chmod +x "$binary"
    hit=true; [ "$state" != miss ] || hit=false
    HOME="$home" PATH="$tmp/mock:$PATH" CACHE_HIT="$hit" GITHUB_PATH="$home/path" bash -e -c "$script" \
      || { echo "FAIL $tool $state script"; fail=1; }
    if [ "$state" = hit ]; then
      [ ! -e "$home/installs" ] || { echo "FAIL $tool hit installed"; fail=1; }
    else
      grep -qF "install $tool --version $version --locked" "$home/installs" 2>/dev/null \
        || { echo "FAIL $tool $state did not install"; fail=1; }
    fi
    grep -qxF "$home/.cargo-tools/$tool/bin" "$home/path" 2>/dev/null \
      || { echo "FAIL $tool $state PATH"; fail=1; }
  done
  home="$tmp/$tool-failed-install"
  mkdir -p "$home"
  if HOME="$home" PATH="$tmp/mock:$PATH" CACHE_HIT=false FAIL_INSTALL=true GITHUB_PATH="$home/path" bash -e -c "$script"; then
    echo "FAIL $tool install failure passed"; fail=1
  fi
  [ ! -e "$home/path" ] || { echo "FAIL $tool install failure set PATH"; fail=1; }
done
[ "$fail" = 0 ] && echo "ci-scope-fj: all tests passed"
exit $fail
