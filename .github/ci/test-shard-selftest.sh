#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Checks test-shard.sh against a stand-in for cargo: the shards together run
# every listed test exactly once; the rest of the workspace runs in shard 1
# alone; failures, crashes and an empty list each fail the shard.

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/test-shard-selftest.XXXXXX") || exit 1
mkdir "$work/bin"
cat > "$work/bin/cargo" <<'EOF'
#!/usr/bin/env bash
echo "$*" >> "$CARGO_LOG"
case " $* " in
    *" --list "*)
        i=0
        while [ $i -lt "$FAKE_TESTS" ]; do
            i=$((i + 1))
            printf 'integration_test::test_%04d_with_a_name_of_ordinary_length: test\r\n' $i
        done
        ;;
    *" --exact "*)
        shift 7  # -p PKG --test SUITE -- --exact, after `test`
        echo "running $# tests"
        for name in "$@"; do
            case $name in
                *"$FAKE_CRASH") exit 3 ;;
                *"$FAKE_FAIL") echo "test $name ... FAILED"; failed=1 ;;
                *) echo "test $name ... ok" ;;
            esac
        done
        [ -z "$failed" ] || { printf '\nfailures:\n\n---- %s stdout ----\n\ntest result: FAILED.\n' "$FAKE_FAIL"; exit 101; }
        echo "test result: ok."
        ;;
esac
exit 0
EOF
chmod +x "$work/bin/cargo"

failures=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected $3, got $2"
        failures=$((failures + 1))
    fi
}

# Runs shard $1 of $2 with $FAKE_TESTS tests; leaves cargo's arguments in
# $work/log.$1 and returns the shard's status.
shard() {
    : > "$work/log.$1"
    CARGO_LOG="$work/log.$1" PATH="$work/bin:$PATH" GITHUB_STEP_SUMMARY='' \
        bash "$here/test-shard.sh" "$1" "$2" cargo test -- --exclude extra > "$work/out.$1" 2>&1
}

export FAKE_TESTS=1870 FAKE_FAIL=none FAKE_CRASH=none
: > "$work/ran"
status=0
for k in 1 2 3; do
    shard $k 3 || status=1
    grep -e '--exact' "$work/log.$k" | sed 's/.*--exact //' | tr ' ' '\n' >> "$work/ran"
done
check "three passing shards succeed" "$status" 0
check "every test runs" "$(sort -u "$work/ran" | grep -c .)" 1870
check "no test runs twice" "$(sort "$work/ran" | uniq -d | grep -c .)" 0
check "shard 1 runs the rest of the workspace" \
    "$(grep -c -e '--workspace --exclude autocxx-integration-tests --exclude extra' "$work/log.1")" 1
check "shard 1 first builds the whole workspace, helper binary included" \
    "$(head -n 1 "$work/log.1")" "test --workspace --no-run --exclude extra"
check "shard 2 does not" "$(grep -c -e '--workspace\|--lib\|--doc' "$work/log.2")" 0
check "batches fit a Windows command line" \
    "$(awk 'length > 30000' "$work"/log.* | grep -c .)" 0

FAKE_FAIL=test_0002_with_a_name_of_ordinary_length shard 2 3
check "a failing test fails its shard" "$?" 1
check "and is named" "$(grep -c '::error title=Test failed (shard 2/3)::integration_test::test_0002' "$work/out.2")" 1

FAKE_CRASH=test_0003_with_a_name_of_ordinary_length shard 3 3
check "a crash fails its shard" "$?" 1

FAKE_TESTS=0 shard 1 3
check "an empty list fails" "$?" 1

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
