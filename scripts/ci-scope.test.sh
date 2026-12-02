#!/usr/bin/env bash
# Tests for the canonical ci-scope.sh (PLAT-986): the repo-neutral behaviour every vendored copy relies on.
# Each repo's own test covers its patterns file and anything specific to its tests.
set -uo pipefail
cd "$(dirname "$0")"
script=$PWD/ci-scope.sh
fail=0
pat=$(mktemp); tmp=$(mktemp -d); trap 'rm -rf "$pat" "$tmp"' EXIT
printf '# comment\ncontent docs/*.md\ncontent *.md\ncontent fastlane/**\n' > "$pat"
field() { sed -n "s/^$1=//p"; }
scope_of() { env CI_SCOPE_PATTERNS="$pat" "$script" --files | field scope; }
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: want $2 got $3"; fail=1; fi; }
files() { printf '%s\n' "$@"; }

expect "docs"                      content "$(files docs/a.md | scope_of)"
expect "root md"                   content "$(files README.md | scope_of)"
expect "** crosses directories"    content "$(files fastlane/metadata/en-US/title.txt | scope_of)"
expect "* does not cross"          full    "$(files docs/x/y.md | scope_of)"
expect "nested md"                 full    "$(files src/README.md | scope_of)"
expect "code"                      full    "$(files src/a.ts | scope_of)"
expect "mixed"                     full    "$(files docs/a.md src/a.ts | scope_of)"
expect "unknown"                   full    "$(files weird.bin | scope_of)"
meta=$tmp/meta
for c in '+' '(' ')' '[' ']' '{' '}' '^' '$' '|' '.'; do
  printf 'content a%sb.md\n' "$c" > "$meta"
  # matches only if the character is read as regex syntax: a+b -> aab, a|b -> a, a.b -> axb, and so on
  for probe in aab.md ab.md axb.md a.md b.md; do
    got=$(echo "$probe" | env CI_SCOPE_PATTERNS="$meta" "$script" --files | field scope)
    expect "literal '$c' vs $probe" full "$got"
  done
  expect "literal '$c' matches itself" content "$(echo "a${c}b.md" | env CI_SCOPE_PATTERNS="$meta" "$script" --files | field scope)"
done
# The deny list must hold even when a repo's patterns say everything is content, and for each path on its own.
all=$tmp/all; echo "content **" > "$all"
deny_full() { expect "deny $1" full "$(files "$1" | env CI_SCOPE_PATTERNS="$all" "$script" --files | field scope)"; }
expect "sanity: content ** allows ordinary paths" content "$(files src/a.ts | env CI_SCOPE_PATTERNS="$all" "$script" --files | field scope)"
for p in .forgejo/workflows/ci.yml sub/.forgejo/x.md .forgejo/ci-scope.patterns scripts/ci-scope.sh scripts/ci-scope.test.sh; do deny_full "$p"; done
for f in package.json package-lock.json npm-shrinkwrap.json yarn.lock pnpm-lock.yaml pnpm-workspace.yaml bun.lock bun.lockb .npmrc .nvmrc \
  Cargo.toml Cargo.lock rust-toolchain rust-toolchain.toml go.mod go.sum go.work go.work.sum Gemfile Gemfile.lock Package.swift \
  Package.resolved Podfile Podfile.lock Cartfile Cartfile.resolved pyproject.toml requirements.txt requirements-dev.txt Pipfile \
  Pipfile.lock poetry.lock uv.lock setup.py setup.cfg tox.ini .python-version build.gradle build.gradle.kts settings.gradle \
  settings.gradle.kts gradle.properties libs.versions.toml gradle-wrapper.properties mise.toml .mise.toml .tool-versions Dockerfile \
  Dockerfile.ci app.Dockerfile Containerfile docker-compose.yml docker-compose.yaml compose.yml compose.yaml; do
  deny_full "$f"; deny_full "sub/dir/$f"
done
expect "empty list"                full    "$(files | scope_of)"
expect "preview for content"       no      "$(files docs/a.md | env CI_SCOPE_PATTERNS="$pat" "$script" --files | field preview)"
expect "preview for full"          yes     "$(files src/a.ts | env CI_SCOPE_PATTERNS="$pat" "$script" --files | field preview)"
for ev in push schedule workflow_dispatch release ""; do
  expect "event '$ev'" full "$(CI_EVENT=$ev CI_SCOPE_PATTERNS=$pat "$script" | field scope)"
done
expect "pull_request without shas" full "$(CI_EVENT=pull_request CI_SCOPE_PATTERNS=$pat "$script" | field scope)"
expect "no patterns file"          full "$(echo docs/a.md | CI_SCOPE_PATTERNS=/nonexistent "$script" --files | field scope)"
echo "wat docs/*" > "$tmp/bad"
expect "unknown rule kind"         full "$(echo docs/a.md | CI_SCOPE_PATTERNS=$tmp/bad "$script" --files | field scope)"
: > "$tmp/empty"
expect "patterns without rules"    full "$(echo docs/a.md | CI_SCOPE_PATTERNS=$tmp/empty "$script" --files | field scope)"
printf '# only a comment\n' > "$tmp/comments"
expect "comments-only patterns"    full "$(echo docs/a.md | CI_SCOPE_PATTERNS=$tmp/comments "$script" --files | field scope)"

# Real git: diff, rename (old path counts), delete, unknown base, GITHUB_OUTPUT.
(
  cd "$tmp" && git init -q && git config user.email t@t && git config user.name t && git config commit.gpgsign false
  mkdir -p docs src && echo d > docs/a.md && echo c > src/x.ts && git add -A && git commit -q -m base
)
base=$(cd "$tmp" && git rev-parse HEAD)
gs() { (cd "$tmp" && git add -A && git commit -q --allow-empty -m head && env CI_EVENT=pull_request CI_BASE_SHA="$1" CI_HEAD_SHA=HEAD CI_SCOPE_PATTERNS="$pat" "$script" | field scope); }
echo more >> "$tmp/docs/a.md"
expect "git: docs edit"            content "$(gs "$base")"
(cd "$tmp" && git mv src/x.ts docs/x.md)
expect "git: code renamed to md"   full    "$(gs "$base")"
(cd "$tmp" && git rm -q docs/a.md)
expect "git: delete md"            content "$(gs "$(cd "$tmp" && git rev-parse HEAD)")"
expect "git: unknown base"         full    "$(cd "$tmp" && CI_EVENT=pull_request CI_BASE_SHA=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef CI_HEAD_SHA=HEAD CI_SCOPE_PATTERNS="$pat" "$script" | field scope)"
(cd "$tmp" && printf x > "$(printf 'docs/a.md\nb.md')" && git add -A >/dev/null 2>&1)
expect "git: newline in a filename" full "$(gs "$(cd "$tmp" && git rev-parse HEAD)")"
out=$tmp/out; : > "$out"; echo docs/a.md | GITHUB_OUTPUT=$out CI_SCOPE_PATTERNS="$pat" "$script" --files > /dev/null
expect "GITHUB_OUTPUT written"     "scope=content preview=no" "$(sed -n 's/^\(scope\|preview\)=/&/p' "$out" | tr '\n' ' ' | sed 's/ reason=.*//; s/ $//')"
[ "$fail" = 0 ] && echo "change-scope: all tests passed"
exit $fail
