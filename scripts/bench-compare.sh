#!/usr/bin/env bash
# Compares benchmark timings of the working tree against a base git ref,
# measured on this machine:
#
#   scripts/bench-compare.sh <base-ref> [notes]
#
# Builds both versions (base in a temporary git worktree), generates one
# synthetic vault, runs base and head benchmarks alternately (to cancel out
# machine drift), then runs bench-compare, which exits 1 on a regression of
# more than 10% (and more than 1 ms). Writes the Markdown table to
# $GITHUB_STEP_SUMMARY when set. Never touches a real vault.
set -euo pipefail

base_ref=${1:?usage: scripts/bench-compare.sh <base-ref> [notes]}
notes=${2:-20000}
rounds=${BENCH_ROUNDS:-2}
runs=${BENCH_RUNS:-3}

repo=$(git rev-parse --show-toplevel)
work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rustnotes-bench.XXXXXX")
exe=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exe=".exe" ;; esac
cleanup() {
  git -C "$repo" worktree remove --force "$work/base" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

echo "== building head (working tree)"
cargo build --release --quiet -p devtools --manifest-path "$repo/Cargo.toml"
head_target=$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" |
  sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')
mkdir -p "$work/head"
for b in bench bench-compare gen-vault; do cp "$head_target/release/$b$exe" "$work/head/"; done

echo "== building base ($base_ref)"
git -C "$repo" worktree add --detach --quiet "$work/base" "$base_ref"
CARGO_TARGET_DIR="$work/base-target" cargo build --release --quiet -p devtools \
  --manifest-path "$work/base/Cargo.toml"

echo "== generating a $notes-note vault"
"$work/head/gen-vault$exe" "$work/vault" "$notes" >/dev/null

base_files=()
head_files=()
for round in $(seq 1 "$rounds"); do
  echo "== round $round/$rounds: base"
  if ! "$work/base-target/release/bench$exe" "$work/vault" --runs "$runs" \
    --json "$work/base-$round.json" >/dev/null 2>"$work/base-$round.err" ||
    [ ! -s "$work/base-$round.json" ]; then
    msg="Base $base_ref cannot write benchmark JSON (older bench tool); comparison skipped."
    echo "$msg"
    [ -n "${GITHUB_STEP_SUMMARY:-}" ] && echo "$msg" >>"$GITHUB_STEP_SUMMARY"
    exit 0
  fi
  base_files+=(--base "$work/base-$round.json")
  echo "== round $round/$rounds: head"
  "$work/head/bench$exe" "$work/vault" --runs "$runs" --json "$work/head-$round.json" >/dev/null
  head_files+=(--head "$work/head-$round.json")
done

status=0
"$work/head/bench-compare$exe" "${base_files[@]}" "${head_files[@]}" >"$work/table.md" || status=$?
cat "$work/table.md"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Benchmarks: $notes notes, head vs \`$base_ref\`"
    cat "$work/table.md"
  } >>"$GITHUB_STEP_SUMMARY"
fi
exit "$status"
