#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Checks plan.sh against stand-in pull requests, and against the real
# test-matrix.json and ci.yml that it has to agree with.

here=$(cd "$(dirname "$0")" && pwd)
real=$here/../workflows/ci.yml
matrix=$here/test-matrix.json
work=$(mktemp -d "${TMPDIR:-/tmp}/plan-selftest.XXXXXX") || exit 1

selectable="test test-libclang examples sanitizer thread-sanitizer force-wrapper-generation force-wrapper-generation-nightly msrv-fixtures"
leg_groups="nightly beta stable macos windows"

failures=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected $3, got $2"
        failures=$((failures + 1))
    fi
}

# pr AUTHOR [LABEL]...: the API's JSON for a pull request, in $work/pr.json.
pr() {
    local author=$1
    shift
    jq -n --arg author "$author" '{number: 1, user: {login: $author}, labels: [$ARGS.positional[] | {name: .}]}' \
        --args "$@" > "$work/pr.json"
}

# plan EVENT [ARGS...]: runs plan.sh; the outputs go to $work/out, what it
# says to $work/say.
plan() {
    : > "$work/out"
    : > "$work/summary"
    local event=$1
    shift
    GITHUB_OUTPUT="$work/out" GITHUB_STEP_SUMMARY="$work/summary" \
        bash "$here/plan.sh" --event "$event" --matrix "${MATRIX:-$matrix}" "$@" > "$work/say" 2>&1
}
# plan_pr [LABEL]...: a pull request by someone, with these labels.
plan_pr() {
    pr someone "$@"
    plan pull_request --pull-request "$work/pr.json"
}

# out KEY: the one value written for KEY, or "!" and how many there were.
out() {
    awk -v k="$1" 'index($0, k "=") == 1 { n++; v = substr($0, length(k) + 2) }
        END { if (n == 1) print v; else print "!" n + 0 }' "$work/out"
}

# legs GROUPS: the legs of those groups in test-matrix.json.
legs() {
    jq -c --arg g "$1" '($g | split(" ") | map(select(length > 0))) as $s
        | map(select(.group as $x | any($s[]; . == $x)))' "$matrix"
}

common() {
    check "$1: thirteen outputs" "$(grep -c . "$work/out")" 13
    check "$1: test-legs counts required-legs" "$(out required-legs | jq length)" "$(out test-legs)"
    check "$1: a summary" "$(grep -c -x '### Plan' "$work/summary")" 1
    check "$1: no line starts a workflow command" "$(grep -c '^::' "$work/say")" 0
}

# expect_all DESCRIPTION REASON: everything runs, for REASON.
expect_all() {
    check "$1: succeeds" "$status" 0
    check "$1: all" "$(out all)" true
    for job in $selectable; do
        check "$1: $job runs" "$(out "$job")" true
    done
    check "$1: nothing may skip" "$(out may-skip)" ""
    check "$1: every leg" "$(out test-matrix)" "$(jq -c . "$matrix")"
    check "$1: as many legs as the file" "$(out test-legs)" "$(jq length "$matrix")"
    check "$1: says why" "$(grep -c -F -e "Everything runs: $2." "$work/say")" 1
    common "$1"
}

# expect DESCRIPTION GROUPS JOBS: the legs of GROUPS and the jobs in JOBS
# run, nothing else.
expect() {
    local selected=$3 skip='' want count
    check "$1: succeeds" "$status" 0
    check "$1: not all" "$(out all)" false
    count=$(legs "$2" | jq length)
    [ "$count" -gt 0 ] && selected="test $selected"
    for job in $selectable; do
        case " $selected " in
            *" $job "*) want=true ;;
            *) want=false skip="$skip $job" ;;
        esac
        check "$1: $job runs: $want" "$(out "$job")" "$want"
    done
    check "$1: may skip the rest" "$(out may-skip)" "${skip# }"
    check "$1: test-legs" "$(out test-legs)" "$count"
    if [ "$count" -gt 0 ]; then
        check "$1: the legs of $2" "$(out test-matrix)" "$(legs "$2")"
    else
        check "$1: a placeholder leg" "$(out test-matrix)" '[{"placeholder":true}]'
    fi
    common "$1"
}

for event in push schedule workflow_dispatch; do
    plan "$event"
    status=$?
    expect_all "$event" "the run is for a $event event, not a pull request"
done
pr someone ci:quick
plan push --pull-request "$work/pr.json"
status=$?
expect_all "push, even with a pull request file" "the run is for a push event, not a pull request"

pr 'dependabot[bot]' ci:quick
plan pull_request --pull-request "$work/pr.json"
status=$?
expect_all "dependabot" "dependabot opened the pull request"

plan_pr dependencies
status=$?
expect_all "dependencies" "the pull request has the dependencies label"
plan_pr dependencies ci:quick
status=$?
expect_all "dependencies with ci:quick" "the pull request has the dependencies label"
plan_pr ci:stable Dependencies
status=$?
expect_all "Dependencies, capitalised" "the pull request has the dependencies label"

plan_pr
status=$?
expect_all "no labels" "the pull request has no ci: label"
plan_pr rust bug "C++"
status=$?
expect_all "only labels without ci:" "the pull request has no ci: label"

plan_pr ci:all
status=$?
expect_all "ci:all" "the pull request has ci:all"
plan_pr ci:quick ci:all ci:stable
status=$?
expect_all "ci:all with others" "the pull request has ci:all"

plan_pr ci:typo
status=$?
expect_all "ci:typo" 'the pull request has unknown ci: labels ["ci:typo"]'
plan_pr ci:stable ci:typo
status=$?
expect_all "ci:typo with ci:stable" 'the pull request has unknown ci: labels ["ci:typo"]'
plan_pr ci:quick CI:Stable
status=$?
expect_all "CI:Stable" 'the pull request has unknown ci: labels ["CI:Stable"]'
plan_pr ci:quick "ci: stable"
status=$?
expect_all "ci: stable" 'the pull request has unknown ci: labels ["ci: stable"]'
plan_pr ci:quick "$(printf 'ci:stable\nci:quick')"
status=$?
expect_all "a label with a newline" 'the pull request has unknown ci: labels ["ci:stable\nci:quick"]'

unreadable="the pull request's labels could not be read"
plan pull_request
status=$?
expect_all "no pull request file" "$unreadable"
plan pull_request --pull-request "$work/missing.json"
status=$?
expect_all "a missing pull request file" "$unreadable"
for bad in '' 'not json' '{"user":' 'null' '[]' '{"labels":[{"name":"ci:quick"}]}' \
    '{"user":{"login":"x"}}' '{"user":{"login":"x"},"labels":{"name":"ci:quick"}}' \
    '{"user":{"login":"x"},"labels":[{"name":7}]}' '{"user":{"login":"x"},"labels":["ci:quick"]}' \
    '{"user":{"login":null},"labels":[{"name":"ci:quick"}]}'; do
    printf '%s' "$bad" > "$work/bad.json"
    plan pull_request --pull-request "$work/bad.json"
    status=$?
    expect_all "pull request JSON '$bad'" "$unreadable"
done

plan_pr ci:quick
status=$?
expect "ci:quick" "" ""
plan_pr ci:quick ci:stable
status=$?
expect "ci:quick with ci:stable" stable "msrv-fixtures"
check "ci:stable: eight legs" "$(out test-legs)" 8
check "ci:stable: says what the labels chose" \
    "$(grep -c -F -x 'Runs what the labels choose: ["ci:quick","ci:stable"].' "$work/say")" 1

for group in $leg_groups; do
    plan_pr "ci:$group"
    status=$?
    case $group in
        stable) expect "ci:$group" "$group" "msrv-fixtures" ;;
        *) expect "ci:$group" "$group" "" ;;
    esac
done
check "ci:windows: nine legs" "$(out test-legs)" 9
for pair in libclang:test-libclang examples:examples sanitizer:sanitizer thread-sanitizer:thread-sanitizer; do
    plan_pr "ci:${pair%%:*}"
    status=$?
    expect "ci:${pair%%:*}" "" "${pair#*:}"
done
plan_pr ci:forced-wrappers
status=$?
expect "ci:forced-wrappers" "" "force-wrapper-generation force-wrapper-generation-nightly"

plan_pr ci:nightly bug ci:windows ci:sanitizer ci:examples ci:nightly
status=$?
expect "a union" "nightly windows" "examples sanitizer"
check "a union: thirteen legs" "$(out test-legs)" 13
plan_pr ci:sanitizer ci:thread-sanitizer
status=$?
expect "both sanitizers" "" "sanitizer thread-sanitizer"

# shellcheck disable=SC2016 # Literal, as a label is.
plan_pr ci:stable "has space" 'quote"s' "it's" '$(touch pwned)' '`touch pwned`' 'a;b|c&d' \
    '::error::boom' '%0A::warning::x' '<b>bold</b>' 'ci-not-a-ci-label'
status=$?
expect "odd label names" stable "msrv-fixtures"
check "odd label names: none reach the outputs" "$(grep -c -e pwned -e quote -e boom "$work/out")" 0
# shellcheck disable=SC2016 # Literal, as a label is.
plan_pr '$(touch pwned)' 'ci:$(touch pwned)' '::error::boom' 'ci:`touch pwned`'
status=$?
# shellcheck disable=SC2016 # Literal, as a label is.
expect_all "odd ci: label names" \
    'the pull request has unknown ci: labels ["ci:$(touch pwned)","ci:`touch pwned`"]'
check "nothing ran a label" \
    "$([ -e pwned ] || [ -e "$here/pwned" ] || [ -e "$work/pwned" ] && echo yes)" ""

# Usage.
GITHUB_OUTPUT="$work/out" bash "$here/plan.sh" --matrix "$matrix" > /dev/null 2>&1
check "no --event is refused" "$?" 2
GITHUB_OUTPUT="$work/out" bash "$here/plan.sh" --event push > /dev/null 2>&1
check "no --matrix is refused" "$?" 2
GITHUB_OUTPUT='' bash "$here/plan.sh" --event push --matrix "$matrix" > /dev/null 2>&1
check "no GITHUB_OUTPUT is refused" "$?" 2
GITHUB_OUTPUT="$work/out" bash "$here/plan.sh" --event push --matrix "$matrix" --pull-request > /dev/null 2>&1
check "a flag without its value is refused" "$?" 2
GITHUB_OUTPUT="$work/out" bash "$here/plan.sh" --event push --matrix "$matrix" --labels x > /dev/null 2>&1
check "an unknown flag is refused" "$?" 2

# A matrix no plan can be made from fails the run.
echo '[]' > "$work/empty-matrix.json"
jq -c '.[0].group = "solaris"' "$matrix" > "$work/odd-matrix.json"
jq -c 'del(.[0].rust)' "$matrix" > "$work/norust-matrix.json"
# Values jq and the workflow's expressions would name differently.
jq -c '.[0].name = ""' "$matrix" > "$work/noname-matrix.json"
jq -c '.[0].runner = ""' "$matrix" > "$work/norunner-matrix.json"
jq -c '.[0].shards = 0' "$matrix" > "$work/zeroshards-matrix.json"
jq -c 'del(.[0].shard)' "$matrix" > "$work/halfshard-matrix.json"
for m in missing empty odd norust noname norunner zeroshards halfshard; do
    MATRIX="$work/$m-matrix.json" plan push
    check "a $m matrix fails" "$?" 1
    check "a $m matrix writes no outputs" "$(grep -c . "$work/out")" 0
done

# The real files.
check "test-matrix.json parses" "$(jq -e 'type == "array"' "$matrix" > /dev/null 2>&1 && echo yes)" yes
check "test-matrix.json has 29 legs" "$(jq length "$matrix")" 29
check "test-matrix.json uses exactly the label groups" \
    "$(jq -r '[.[].group] | unique | join(" ")' "$matrix")" \
    "$(printf '%s' "$leg_groups" | tr ' ' '\n' | sort | tr '\n' ' ' | sed 's/ $//')"
check "test-matrix.json uses only the keys ci.yml knows" \
    "$(jq -r '[.[] | keys[]] | unique - ["group", "rust", "name", "os", "runner", "flags", "coverage", "coverage-flag", "shard", "shards"] | length' "$matrix")" 0
plan push
check "every leg has its own check name" "$(out required-legs | jq '(unique | length) == length and length == 29')" true

# block ID: the lines of job ID in ci.yml.
block() {
    awk -v id="$1" '/^jobs:/ { j = 1; next } j && /^[^ #]/ { j = 0 }
        j && /^  [A-Za-z_]/ { inside = ($0 ~ "^  " id ":") }
        j && inside' "$real"
}
for job in $selectable; do
    check "ci.yml: $job needs the plan" "$(block "$job" | grep -c -x '    needs: \[plan\]')" 1
    check "ci.yml: $job runs on the plan's word" \
        "$(block "$job" | grep -c -x -F "    if: needs.plan.outputs.$job == 'true'")" 1
done
check "ci.yml: only those jobs need the plan, besides the gate" \
    "$(grep -c -x '    needs: \[plan\]' "$real")" 8
check "ci.yml: only those jobs run on the plan's word" \
    "$(grep -c 'if: .*needs\.plan\.outputs' "$real")" 8
for key in all $selectable test-matrix test-legs required-legs may-skip; do
    check "ci.yml: the plan job passes $key on" \
        "$(block plan | grep -c -x -F "      $key: \${{ steps.plan.outputs.$key }}")" 1
done
# shellcheck disable=SC2016 # The workflow's text.
check "ci.yml: the plan job reads the pull request from the API" \
    "$(block plan | grep -c -F 'gh api "repos/$GITHUB_REPOSITORY/pulls/$PR"')" 1
# shellcheck disable=SC2016 # The workflow's text.
check "ci.yml: the test job takes the plan's legs" \
    "$(block test | grep -c -x -F '        include: ${{ fromJSON(needs.plan.outputs.test-matrix) }}')" 1
# plan.sh spells the legs' check names the same way.
check "ci.yml: the test job's name is the one plan.sh spells" \
    "$(block test | grep -c -x -F "    name: Test \${{matrix.name || format('Rust {0}', matrix.rust)}}\${{matrix.shards && format(' ({0}/{1})', matrix.shard, matrix.shards) || ''}}")" 1
check "ci.yml: the test job runs a leg on its runner" \
    "$(block test | grep -c -x -F "    runs-on: \${{ matrix.runner || format('{0}-latest', matrix.os || 'ubuntu') }}")" 1
check "ci.yml: no expression reads a leg's group" "$(grep -c 'matrix\.group\|matrix\[.group.\]' "$real")" 0
check "ci.yml: the gate takes the plan" "$(block ci-passed | grep -c -e '--plan plan')" 1
check "ci.yml: the gate needs the plan" "$(block ci-passed | grep -c -x '      - plan')" 1
check "ci.yml: the self-test runs this" \
    "$(block ci-self-test | grep -c -x -F '      - run: bash .github/ci/plan-selftest.sh')" 1

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
