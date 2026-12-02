#!/usr/bin/env bash
# Change-aware CI scope (PLAT-986). Prints and exports `scope=content` or `scope=full`.
#
# One shared script, vendored unchanged into every repo (canonical copy: rasterstate/fleet,
# ci/change-scope/). Repo-specific behaviour lives only in .forgejo/ci-scope.patterns.
#
# The answer is `content` only when ALL of these hold; any doubt means `full`:
#   1. the event is a pull_request (pushes, tags, schedules and dispatches are always full);
#   2. the changed-file list could be computed (base and head resolve, git diff succeeds, it is not empty);
#   3. every changed path (both sides of a rename or move) matches a `content` rule;
#   4. no path is on the built-in deny list (.forgejo/**, ci-scope files, lockfiles, package manifests and toolchain pins),
#      which no patterns file can override, so a PR cannot widen what counts as content.
#
# Also prints preview=yes|no: yes unless the scope is content, i.e. whether a PR preview should be built.
#
# Needs only bash and git: it runs before any toolchain is installed, on every repo's runner image.
#
# Inputs (env): CI_EVENT, CI_REF, CI_BASE_SHA, CI_HEAD_SHA; CI_SCOPE_PATTERNS (default .forgejo/ci-scope.patterns).
# `--files` reads the changed paths from stdin instead of git (used by the tests).
set -uo pipefail

patterns=${CI_SCOPE_PATTERNS:-.forgejo/ci-scope.patterns}
mode=git
[ "${1:-}" = "--files" ] && mode=stdin

emit() { # scope reason
  local preview=yes
  [ "$1" = content ] && preview=no
  echo "scope=$1"; echo "preview=$preview"; echo "reason=$2"
  if [ -n "${GITHUB_OUTPUT:-}" ]; then { echo "scope=$1"; echo "preview=$preview"; echo "reason=$2"; } >> "$GITHUB_OUTPUT"; fi
  exit 0
}
full() { emit full "$1"; }

# glob -> anchored ERE: ** crosses directories, * and ? do not.
to_re() {
  local g=$1 out="" c i=0
  while [ $i -lt ${#g} ]; do
    c=${g:$i:1}
    case $c in
      '*') if [ "${g:$((i + 1)):1}" = '*' ]; then out+='.*'; i=$((i + 1)); else out+='[^/]*'; fi ;;
      '?') out+='[^/]' ;;
      '.'|'+'|'('|')'|'['|']'|'{'|'}'|'^'|'$'|'|'|'\') out+="\\$c" ;;
      *) out+=$c ;;
    esac
    i=$((i + 1))
  done
  printf '^%s$' "$out"
}

denied() {
  case $1 in .forgejo/*|*/.forgejo/*|*ci-scope*) return 0 ;; esac
  case ${1##*/} in # package manifests, lockfiles and toolchain pins, at any depth
    package.json|package-lock.json|npm-shrinkwrap.json|yarn.lock|pnpm-lock.yaml|pnpm-workspace.yaml|bun.lock|bun.lockb|.npmrc|.nvmrc) return 0 ;;
    Cargo.toml|Cargo.lock|rust-toolchain|rust-toolchain.toml|go.mod|go.sum|go.work|go.work.sum) return 0 ;;
    Gemfile|Gemfile.lock|Package.swift|Package.resolved|Podfile|Podfile.lock|Cartfile|Cartfile.resolved) return 0 ;;
    pyproject.toml|requirements*.txt|Pipfile|Pipfile.lock|poetry.lock|uv.lock|setup.py|setup.cfg|tox.ini|.python-version) return 0 ;;
    build.gradle|build.gradle.kts|settings.gradle|settings.gradle.kts|gradle.properties|libs.versions.toml|gradle-wrapper.properties) return 0 ;;
    mise.toml|.mise.toml|.tool-versions|Dockerfile|Dockerfile.*|*.Dockerfile|Containerfile|docker-compose.yml|docker-compose.yaml|compose.yml|compose.yaml) return 0 ;;
  esac
  return 1
}

if [ "$mode" = git ]; then
  [ "${CI_EVENT:-}" = pull_request ] || full "event ${CI_EVENT:-unknown} always runs the full suite"
  [ -n "${CI_BASE_SHA:-}" ] && [ -n "${CI_HEAD_SHA:-}" ] || full "base or head sha missing"
  git cat-file -e "$CI_BASE_SHA^{commit}" 2>/dev/null || full "base commit not available"
  git cat-file -e "$CI_HEAD_SHA^{commit}" 2>/dev/null || full "head commit not available"
  raw=$(git diff --name-only --no-renames -z "$CI_BASE_SHA" "$CI_HEAD_SHA" | tr -cd '\n' | wc -c) || full "git diff failed"
  [ "${raw// /}" = 0 ] || full "a changed path contains a newline"
  files=$(git diff --name-only --no-renames -z "$CI_BASE_SHA" "$CI_HEAD_SHA" | tr '\0' '\n') || full "git diff failed"
else
  files=$(cat)
fi
[ -n "$files" ] || full "empty change list"
[ -f "$patterns" ] || full "no patterns file at $patterns"

content_re=(); nrules=0 # a counter, because expanding an empty array under set -u fails on bash 3.2 (macOS runners)
while IFS= read -r line || [ -n "$line" ]; do
  line=${line%%#*}
  kind=${line%%[[:space:]]*}; glob=${line#"$kind"}; glob=${glob#"${glob%%[![:space:]]*}"}; glob=${glob%"${glob##*[![:space:]]}"}
  [ -n "$kind" ] || continue
  case $kind in
    content) content_re+=("$(to_re "$glob")"); nrules=$((nrules + 1)) ;;
    *) full "unknown rule kind '$kind' in $patterns" ;;
  esac
done < "$patterns"
[ "$nrules" -gt 0 ] || full "patterns file has no rules"

n=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  n=$((n + 1))
  denied "$f" && full "$f is on the deny list"
  ok=0
  for re in "${content_re[@]}"; do [[ $f =~ $re ]] && { ok=1; break; }; done
  [ $ok = 1 ] || full "$f matches no content rule"
done <<< "$files"
[ $n -gt 0 ] || full "empty change list"
emit content "$n changed path(s), all content"
