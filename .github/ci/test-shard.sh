#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Runs one shard of the workspace's tests:
#
#   test-shard.sh [--no-doctests] SHARD SHARDS CARGO_TEST_COMMAND... [-- WORKSPACE_ARGS...]
#
# e.g. `test-shard.sh 2 3 cargo test` or
#      `test-shard.sh 1 4 cargo -Z build-std test --target T -- --exclude autocxx-macro`.
#
# The integration suite's test binary is split by name: every shard lists its
# tests, sorts them and takes every SHARDS-th one. Every other test that
# `cargo test --workspace` runs by default runs in shard 1 alone, doctests
# too unless --no-doctests leaves them to the caller.
#
# Every cargo invocation carries `--workspace WORKSPACE_ARGS` and narrows only
# by target flags: `-p` would resolve a different feature set and rebuild.
# The targets shard 1 names are read from `cargo metadata` with jq.
#
# One test process per runner, as with a plain `cargo test`: the suite's
# fixture lanes are directories shared by every process using the target
# directory (integration-tests/src/lib.rs, `LaneDirs::lanes`), so two
# at once would corrupt each other's builds.
#
# bash 3.2 compatible: it is what macOS runs as `bash`.

set -o pipefail

package=autocxx-integration-tests
suite=integration_tests
# Test names go on the command line in batches no longer than this, well under
# Windows' 32767-character limit on a command line.
max_batch_chars=8000

usage() {
    echo "usage: $0 [--no-doctests] SHARD SHARDS CARGO_TEST_COMMAND... [-- WORKSPACE_ARGS...]" >&2
    exit 2
}

run_doctests=1
if [ "${1-}" = "--no-doctests" ]; then
    run_doctests=
    shift
fi
[ $# -ge 3 ] || usage
shard=$1
shards=$2
shift 2
case "$shard$shards" in *[!0-9]*) usage ;; esac
[ "$shard" -ge 1 ] && [ "$shard" -le "$shards" ] || usage

cmd=()
while [ $# -gt 0 ] && [ "$1" != "--" ]; do
    cmd+=("$1")
    shift
done
[ $# -gt 0 ] && shift
workspace_args=("$@")

label="shard $shard/$shards"
work=$(mktemp -d "${TMPDIR:-/tmp}/test-shard.XXXXXX") || exit 1
problems="$work/problems"
failed="$work/failed"
details="$work/details"
: > "$problems"
: > "$failed"
: > "$details"

problem() {
    echo "$1" >> "$problems"
    echo "::error title=Tests ($label)::$1"
}

ws() {
    "${cmd[@]}" --workspace "${workspace_args[@]}" "$@"
}

excluded=
i=0
while [ $i -lt ${#workspace_args[@]} ]; do
    case ${workspace_args[$i]} in
        --exclude) i=$((i + 1)); excluded="$excluded${workspace_args[$i]}
" ;;
        --exclude=*) excluded="$excluded${workspace_args[$i]#--exclude=}
" ;;
    esac
    i=$((i + 1))
done

# Prints, one per line: "!" and a problem; "@doc" when some library is
# doctested; the target flags and names that select every target
# `cargo test` runs by default besides the suite; "@end" last. Cargo's
# defaults: https://doc.rust-lang.org/cargo/commands/cargo-test.html#target-selection
# Explicit flags differ from them in ways the "!" lines refuse: `--lib` and
# `--doc` ignore `test = false` and `doctest = false`; a named target
# selects every target of that kind and name; a named target missing its
# required features is an error rather than skipped.
IFS= read -r -d '' select_targets <<'JQ'
def is_lib: any(.kind[]; IN("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"));
($excluded | split("\n") | map(select(length > 0))) as $ex
| [.packages[].name] as $names
| ($ex[] | select(IN($names[]) | not) | "!--exclude \(.) names no package in the workspace"),
  ([.packages[] | select(.name | IN($ex[]) | not) | .name as $p | .targets[]
    | {pkg: $p, name, test, doctest, rf: (."required-features" // []),
       class: (if is_lib then "lib" else .kind[0] end)}]
   | . as $t
   | [$t[] | select(.class == "test" and .name == $suite)] as $s
   | (if ($s | length) == 0 then "!No test target named \($suite) in the packages tested"
      elif ($s | length) > 1 then "!Test targets named \($suite) in more than one package: \([$s[].pkg] | join(", "))"
      elif $s[0].pkg != $package then "!The test target \($suite) is in \($s[0].pkg), not \($package)"
      elif ($s[0].test | not) then "!The test target \($suite) has test = false"
      else empty end),
     ($t[] | select(.class == "lib" and (.test | not)) | "!\(.pkg)'s library has test = false, which --lib does not honour"),
     ($t[] | select(.class == "lib" and (.doctest | not)) | "!\(.pkg)'s library has doctest = false, which --doc does not honour"),
     ($t[] | select(.class != "custom-build" and .test and (.rf | length) > 0)
      | "!\(.pkg)'s \(.class) target \(.name) has required-features, which a named target does not skip"),
     (if any($t[]; .class == "lib" and .doctest) then "@doc" else empty end),
     (if any($t[]; .class == "lib") then "--lib" else empty end),
     ($t | map(select(IN(.class; "bin", "test", "example", "bench")
                      and (.class != "test" or .name != $suite)))
      | group_by([.class, .name])[]
      | if any(.[]; .test) and any(.[]; .test | not)
        then "!\(.[0].class) targets named \(.[0].name) differ in their test setting; --\(.[0].class) \(.[0].name) would select both"
        elif any(.[]; .test) then "--\(.[0].class)", .[0].name
        else empty end)),
  "@end"
JQ

# Plain cargo: the metadata does not depend on the test command's flags.
if "${cmd[0]}" metadata --no-deps --format-version 1 > "$work/metadata.json" &&
    jq -r --arg excluded "$excluded" --arg suite "$suite" --arg package "$package" \
        "$select_targets" < "$work/metadata.json" > "$work/selection.raw"; then
    tr -d '\r' < "$work/selection.raw" > "$work/selection"
else
    : > "$work/selection"
fi
if [ "$(tail -n 1 "$work/selection")" != "@end" ]; then
    problem "Reading the workspace's test targets with cargo metadata and jq failed; see the output above."
fi
sed -n 's/^!//p' "$work/selection" | while IFS= read -r line; do
    problem "$line"
done
if [ -s "$problems" ]; then
    cat "$problems"
    exit 1
fi
doctests=
rest=()
while IFS= read -r line; do
    case $line in
        @doc) doctests=1 ;;
        @end) ;;
        *) rest+=("$line") ;;
    esac
done < "$work/selection"

if [ "$shard" -eq 1 ]; then
    echo "Workspace tests outside the integration suite (shard 1 only)"
    # Everything an unsharded run builds, examples and binaries included.
    ws --no-run ||
        problem "Building the workspace's tests failed; see the output above."
    if [ ${#rest[@]} -gt 0 ]; then
        ws "${rest[@]}" ||
            problem "Workspace tests outside --test $suite failed; see their output above."
    else
        echo "No test targets besides --test $suite."
    fi
    if [ -z "$run_doctests" ]; then
        echo "Doctests left to the caller (--no-doctests)."
    elif [ -n "$doctests" ]; then
        ws --doc || problem "Doctests failed; see their output above."
    else
        echo "No doctested libraries."
    fi
fi

echo "::group::Build and list --test $suite"
ws --test "$suite" --no-run
build=$?
if [ $build -eq 0 ]; then
    ws --test "$suite" -- --list --format terse > "$work/list.raw"
    build=$?
fi
echo "::endgroup::"
if [ $build -ne 0 ]; then
    problem "Building or listing --test $suite failed; see the 'Build and list' group above."
    cat "$problems"
    exit 1
fi

tr -d '\r' < "$work/list.raw" | sed -n 's/: test$//p' | LC_ALL=C sort > "$work/all"
total=$(wc -l < "$work/all" | tr -d ' ')
awk -v shard="$shard" -v shards="$shards" '(NR - 1) % shards == shard - 1' "$work/all" \
    > "$work/mine"
mine=$(wc -l < "$work/mine" | tr -d ' ')
if [ "$total" -eq 0 ] || [ "$mine" -eq 0 ]; then
    problem "No tests selected: --list gave $total names, this shard took $mine."
    exit 1
fi
echo "$label: $mine of the $total tests in --test $suite"

batches=$(awk -v dir="$work" -v max="$max_batch_chars" '
    BEGIN { batch = 1 }
    {
        if (chars > 0 && chars + length($0) + 1 > max) { batch++; chars = 0 }
        print > (dir "/batch." sprintf("%03d", batch))
        chars += length($0) + 1
    }
    END { print batch }' "$work/mine")

b=0
for batch in "$work"/batch.*; do
    b=$((b + 1))
    expected=$(wc -l < "$batch" | tr -d ' ')
    log="$batch.log"
    echo "::group::$label, batch $b/$batches: $expected tests"
    names=()
    while IFS= read -r name; do
        names+=("$name")
    done < "$batch"
    ws --test "$suite" -- --exact "${names[@]}" 2>&1 | tee "$log"
    status=${PIPESTATUS[0]}
    echo "::endgroup::"
    tr -d '\r' < "$log" > "$log.clean"
    ran=$(sed -n 's/^running \([0-9][0-9]*\) tests*$/\1/p' "$log.clean" | tail -n 1)
    sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' "$log.clean" > "$log.failed"
    cat "$log.failed" >> "$failed"
    # libtest's report: each failure's output, then the list of names.
    awk '/^failures:$/ { on = 1 } /^test result:/ { on = 0 } on' "$log.clean" >> "$details"
    if [ "$ran" != "$expected" ]; then
        problem "Batch $b/$batches ran ${ran:-no} tests of $expected: the test process stopped early. Its log is in the group of that name above."
    elif [ "$status" -ne 0 ] && [ ! -s "$log.failed" ]; then
        problem "Batch $b/$batches exited with status $status without naming a failed test. Its log is in the group of that name above."
    fi
done

count=$(wc -l < "$failed" | tr -d ' ')
if [ "$count" -gt 0 ]; then
    problem "Failed tests in $label: $count."
fi
if [ ! -s "$problems" ]; then
    echo "$label: all $mine tests in --test $suite ran; none failed."
    exit 0
fi

echo
echo "==== $label: failures ===="
cat "$details"
while read -r name; do
    echo "::error title=Test failed ($label)::$name"
done < "$failed"
if [ -n "$GITHUB_STEP_SUMMARY" ]; then
    {
        echo "### Tests, $label"
        sed 's/^/- /' "$problems"
        if [ "$count" -gt 0 ]; then
            echo
            echo "Failed tests:"
            awk '{ print "- \140" $0 "\140" }' "$failed"
        fi
    } >> "$GITHUB_STEP_SUMMARY"
fi
exit 1
