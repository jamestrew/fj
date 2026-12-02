#!/usr/bin/env bash
# Fails when a file the repo's patterns call content is named by a file that is not content (PLAT-986).
#
# A content-only change skips the build and tests, so it is safe only if no code, script or workflow reads the content
# files. This scan takes every tracked file that ci-scope.sh classifies as content, finds the tracked files that mention
# its path (or, in code files, its file name) anywhere in their text, and fails for each mention that is not listed in the allowlist. Most mentions are
# comments or documentation links; the allowlist records them once, with a reason, so a new mention is a decision and
# not a surprise. It cannot see a path assembled from variables.
#
# An allowlist entry is bound to the mention itself: it carries a checksum of the reader's lines that name the file, so
# a later real read added to an already-allowed reader changes the checksum and fails again. On a failure the message
# prints the line to copy.
#
# Usage: ci-content-unread.sh            (from a repo root; needs bash, git, grep, cksum)
# Env:   CI_SCOPE_PATTERNS   patterns file (default .forgejo/ci-scope.patterns)
#        CI_SCOPE_MENTIONS   allowlist (default .forgejo/ci-scope.mentions): lines `<content path> <reader path> <checksum>  # why`
#        CI_SCOPE_SCRIPT     classifier (default scripts/ci-scope.sh, then Scripts/ci-scope.sh)
set -uo pipefail
patterns=${CI_SCOPE_PATTERNS:-.forgejo/ci-scope.patterns}
mentions=${CI_SCOPE_MENTIONS:-.forgejo/ci-scope.mentions}
script=${CI_SCOPE_SCRIPT:-}
[ -n "$script" ] || { script=scripts/ci-scope.sh; [ -e "$script" ] || script=Scripts/ci-scope.sh; }
[ -f "$script" ] && [ -f "$patterns" ] || { echo "ci-content-unread: missing $script or $patterns" >&2; exit 2; }

# 0 = content, 1 = not content, 2 = the classifier failed (the guard then fails closed).
is_content() {
  local out
  out=$(printf '%s\n' "$1" | CI_SCOPE_PATTERNS="$patterns" bash "$script" --files) || return 2
  case $out in *$'\n'scope=content*|scope=content*) return 0 ;; *scope=full*) return 1 ;; *) return 2 ;; esac
}
die() { echo "ci-content-unread: $*" >&2; exit 2; }

tracked=$(git ls-files) || die "git ls-files failed"
[ -n "$tracked" ] || die "git ls-files listed nothing"
content=""
while IFS= read -r f; do
  is_content "$f"; case $? in 0) content+="$f"$'\n' ;; 1) ;; *) die "classifier failed on $f" ;; esac
done <<< "$tracked"
[ -n "$content" ] || { echo "ci-content-unread: no tracked file is content (nothing to check)"; exit 0; }

# Checksum of the reader's lines that contain the needle (POSIX cksum: no sha256sum on stock macOS).
fingerprint() { git grep -hIF -e "$2" -- "$1" 2>/dev/null | LC_ALL=C sort | cksum | cut -d' ' -f1; }

allowed() { # content reader needle
  [ -f "$mentions" ] || return 1
  local c r f want
  want=$(fingerprint "$2" "$3")
  while read -r c r f _; do
    case $c in ''|'#'*) continue ;; esac
    [ "$c" = "$1" ] && [ "$r" = "$2" ] && [ "$f" = "$want" ] && return 0
  done < "$mentions"
  return 1
}

# A reader can name a file by its full path, or relative to its own directory (include_str!("a.md")), so the file
# name is searched too, in every tracked file. Noise from common names (README.md) goes in the allowlist once.
rc=0
check() { # content-path  needle  pathspec...
  local c=$1 needle=$2 r st out; shift 2
  out=$(git grep -lIF -e "$needle" -- "$@" ":(exclude)$mentions") ; st=$?
  [ "$st" -le 1 ] || die "git grep failed (status $st) for $needle"
  while IFS= read -r r; do
    [ -n "$r" ] && [ "$r" != "$c" ] || continue
    is_content "$r"; case $? in 0) continue ;; 1) ;; *) die "classifier failed on $r" ;; esac
    allowed "$c" "$r" "$needle" || {
      echo "UNREAD? $c is content but $r mentions \"$needle\". If that mention is only a comment, add this line to $mentions"
      echo "        with a reason; otherwise make $c not content:   $c $r $(fingerprint "$r" "$needle")  # why"
      rc=1
    }
  done <<< "$out"
}
while IFS= read -r c; do
  [ -n "$c" ] || continue
  check "$c" "$c" .
  base=${c##*/}
  [ "$base" = "$c" ] || check "$c" "$base" .
done <<< "$content"
[ "$rc" = 0 ] && echo "ci-content-unread: ok ($(printf '%s' "$content" | grep -c .) content files)"
exit $rc
