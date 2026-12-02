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

# Gating: every step of `check` after the classifier carries `!= 'content'`, and coverage and live-e2e skip on it.
ci=.forgejo/workflows/ci.yml
after=$(awk '/^      - name: Classify the change$/{f=1;next} f&&/^  # Intent-precise coverage/{exit} f' "$ci")
steps=$(printf '%s\n' "$after" | grep -c '^      - name: ')
gated=$(printf '%s\n' "$after" | grep -c "^        if: .*scope != 'content'")
[ "$steps" -gt 0 ] && [ "$gated" = "$steps" ] || { echo "FAIL check: $gated of $steps steps after the classifier are gated"; fail=1; }
[ "$(grep -c "if: \${{ needs.check.outputs.scope != 'content' }}" "$ci")" = 2 ] || { echo "FAIL coverage and live-e2e must skip on needs.check.outputs.scope"; fail=1; }
[ "$fail" = 0 ] && echo "ci-scope-fj: all tests passed"
exit $fail
