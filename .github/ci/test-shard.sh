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
#   test-shard.sh SHARD SHARDS CARGO_TEST_COMMAND... [-- WORKSPACE_ARGS...]
#
# e.g. `test-shard.sh 2 3 cargo test` or
#      `test-shard.sh 1 4 cargo -Z build-std test --target T -- --exclude autocxx-macro`.
#
# The integration suite's test binary is split by name: every shard lists its
# tests, sorts them and takes every SHARDS-th one. Every other test in the
# workspace runs in shard 1 alone, which is the only shard WORKSPACE_ARGS reach.
#
# One test process per runner, as with a plain `cargo test`: the suite's
# fixture lanes are directories shared by every process using the target
# directory (integration-tests/src/lib.rs, `LinkableTryBuilder::lanes`), so two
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
    echo "usage: $0 SHARD SHARDS CARGO_TEST_COMMAND... [-- WORKSPACE_ARGS...]" >&2
    exit 2
}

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

if [ "$shard" -eq 1 ]; then
    echo "Workspace tests outside the integration suite (shard 1 only)"
    # Everything an unsharded `--workspace` run builds. Tests elsewhere in the
    # workspace (autocxx-gen's cmd_test) run fixtures through $package's
    # autocxx-trybuild-child binary, which cargo builds only when $package
    # itself is selected; without it they fall back to building in-process.
    "${cmd[@]}" --workspace --no-run "${workspace_args[@]}" ||
        problem "Building the workspace's tests failed; see the output above."
    "${cmd[@]}" --workspace --exclude "$package" "${workspace_args[@]}" ||
        problem "Workspace tests outside $package failed; see their output above."
    "${cmd[@]}" -p "$package" --lib --test builder_e2e_test ||
        problem "$package's unit tests or builder_e2e_test failed; see their output above."
    "${cmd[@]}" -p "$package" --doc ||
        problem "$package's doctests failed; see their output above."
fi

echo "::group::Build and list $package --test $suite"
"${cmd[@]}" -p "$package" --test "$suite" --no-run
build=$?
if [ $build -eq 0 ]; then
    "${cmd[@]}" -p "$package" --test "$suite" -- --list --format terse > "$work/list.raw"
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
    "${cmd[@]}" -p "$package" --test "$suite" -- --exact "${names[@]}" 2>&1 | tee "$log"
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
            sed 's/^\(.*\)$/- `\1`/' "$failed"
        fi
    } >> "$GITHUB_STEP_SUMMARY"
fi
exit 1
