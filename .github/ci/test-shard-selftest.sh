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
# alone; every invocation selects the whole workspace; failures, crashes, an
# empty list and unusable metadata each fail the shard.

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/test-shard-selftest.XXXXXX") || exit 1
mkdir "$work/bin"
cat > "$work/bin/cargo" <<'EOF'
#!/usr/bin/env bash
echo "$*" >> "$CARGO_LOG"
case " $* " in
    " metadata "*)
        [ -f "$FAKE_METADATA" ] || exit 1
        cat "$FAKE_METADATA"
        ;;
    *" --list "*)
        i=0
        while [ $i -lt "$FAKE_TESTS" ]; do
            i=$((i + 1))
            printf 'integration_test::test_%04d_with_a_name_of_ordinary_length: test\r\n' $i
        done
        ;;
    *" --exact "*)
        while [ "$1" != "--exact" ]; do shift; done
        shift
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

# target KIND NAME [TEST [DOCTEST]]
target() {
    printf '{"kind":["%s"],"name":"%s","test":%s,"doctest":%s,"required-features":[]}' \
        "$1" "$2" "${3:-true}" "${4:-false}"
}
# package NAME TARGET...
package() {
    local name=$1 sep=
    shift
    printf '{"name":"%s","targets":[' "$name"
    for t in "$@"; do printf '%s%s' "$sep" "$t"; sep=,; done
    printf ']}'
}
packages=(
    "$(package autocxx-integration-tests "$(target lib autocxx_integration_tests true true)" \
        "$(target bin some-helper false)" "$(target test integration_tests)" \
        "$(target test builder_e2e_test)")"
    "$(package autocxx-gen "$(target bin autocxx-gen)" "$(target test cmd_test)")"
    "$(package autocxx-macro "$(target proc-macro autocxx_macro true true)")"
    "$(package autocxx-engine "$(target lib autocxx_engine true true)" \
        "$(target custom-build build-script-build false)")"
    "$(package extra "$(target lib extra true true)" "$(target test extra_test)")"
)
metadata() {
    local sep=
    printf '{"packages":['
    for p in "$@"; do printf '%s%s' "$sep" "$p"; sep=,; done
    printf ']}\n'
}
metadata "${packages[@]}" > "$work/metadata.json"
metadata "${packages[@]}" "$(package other "$(target test integration_tests)")" > "$work/duplicate.json"
echo '{"packages":' > "$work/truncated.json"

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
tests_run() {
    grep -c '^test ' "$work/log.$1"
}

export FAKE_TESTS=1870 FAKE_FAIL=none FAKE_CRASH=none FAKE_METADATA="$work/metadata.json"
: > "$work/ran"
status=0
for k in 1 2 3; do
    shard $k 3 || status=1
    grep -e '--exact' "$work/log.$k" | sed 's/.*--exact //' | tr ' ' '\n' >> "$work/ran"
done
check "three passing shards succeed" "$status" 0
check "every test runs" "$(sort -u "$work/ran" | grep -c .)" 1870
check "no test runs twice" "$(sort "$work/ran" | uniq -d | grep -c .)" 0
check "no invocation narrows by package" \
    "$(cat "$work"/log.* | grep -c -e ' -p \|--exclude autocxx-integration-tests')" 0
check "every test invocation selects the workspace and its arguments" \
    "$(grep -h '^test ' "$work"/log.* | grep -v -c '^test --workspace --exclude extra ')" 0
check "shard 1 first builds the whole workspace, helper binary included" \
    "$(grep '^test ' "$work/log.1" | head -n 1)" "test --workspace --exclude extra --no-run"
check "shard 1 runs every other tested target, in its package or another" \
    "$(grep -c -x -e 'test --workspace --exclude extra --lib --bin autocxx-gen --test builder_e2e_test --test cmd_test' "$work/log.1")" 1
check "shard 1 runs the doctests" \
    "$(grep -c -x -e 'test --workspace --exclude extra --doc' "$work/log.1")" 1
check "no target of an excluded package is requested" \
    "$(cat "$work"/log.* | grep -c extra_test)" 0
check "no target with test = false is requested" \
    "$(cat "$work"/log.* | grep -c some-helper)" 0
check "shards 2 and 3 run only the suite" \
    "$(cat "$work/log.2" "$work/log.3" | grep '^test ' | grep -v -c -e '--test integration_tests')" 0
check "batches fit a Windows command line" \
    "$(awk 'length > 30000' "$work"/log.* | grep -c .)" 0

exact() {
    grep -e '--exact' "$1" | sed 's/.*--exact //' | tr ' ' '\n'
}
exact "$work/log.1" > "$work/plain.1"
: > "$work/log.1"
CARGO_LOG="$work/log.1" PATH="$work/bin:$PATH" GITHUB_STEP_SUMMARY='' \
    bash "$here/test-shard.sh" --no-doctests 1 3 cargo test -- --exclude extra > "$work/out.1" 2>&1
check "--no-doctests: shard 1 succeeds" "$?" 0
check "--no-doctests: shard 1 runs no doctests" "$(grep -c -e '--doc' "$work/log.1")" 0
check "--no-doctests: shard 1 still runs every other tested target" \
    "$(grep -c -x -e 'test --workspace --exclude extra --lib --bin autocxx-gen --test builder_e2e_test --test cmd_test' "$work/log.1")" 1
check "--no-doctests: shard 1 still runs its share of the suite" "$(exact "$work/log.1" | grep -c .)" 624
check "--no-doctests: and the same tests as without it" \
    "$(exact "$work/log.1" | cmp -s - "$work/plain.1" && echo same)" same

PATH="$work/bin:$PATH" bash "$here/test-shard.sh" --no-doctests 1 3 > /dev/null 2>&1
check "--no-doctests without a command is a usage error" "$?" 2

FAKE_FAIL=test_0002_with_a_name_of_ordinary_length shard 2 3
check "a failing test fails its shard" "$?" 1
check "and is named" "$(grep -c '::error title=Test failed (shard 2/3)::integration_test::test_0002' "$work/out.2")" 1

FAKE_CRASH=test_0003_with_a_name_of_ordinary_length shard 3 3
check "a crash fails its shard" "$?" 1

FAKE_TESTS=0 shard 1 3
check "an empty list fails" "$?" 1

FAKE_METADATA="$work/duplicate.json" shard 2 3
check "a second test target named like the suite fails" "$?" 1
check "and runs nothing" "$(tests_run 2)" 0
check "and is named" "$(grep -c '^::error.*integration_tests in more than one package' "$work/out.2")" 1

FAKE_METADATA="$work/missing.json" shard 1 3
check "failing metadata fails" "$?" 1
check "and runs nothing" "$(tests_run 1)" 0

FAKE_METADATA="$work/truncated.json" shard 1 3
check "unparseable metadata fails" "$?" 1
check "and runs nothing" "$(tests_run 1)" 0

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
