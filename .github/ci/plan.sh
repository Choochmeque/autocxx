#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Decides which of the workflow's label-selectable jobs a run needs:
#
#   plan.sh --event NAME --matrix FILE [--pull-request FILE]
#
# NAME is the event that started the run. The --matrix FILE holds the legs of
# the `test` job, each with a `group`. The --pull-request FILE is the API's
# JSON for the pull request, read on pull_request events only; when it is
# missing or not as expected, everything runs. Writes to $GITHUB_OUTPUT:
#
#   all            true or false
#   test, test-libclang, examples, sanitizer, thread-sanitizer,
#   force-wrapper-generation, force-wrapper-generation-nightly, msrv-fixtures
#                  true or false: whether the job runs
#   test-matrix    the selected legs as a JSON array; one placeholder leg
#                  when none is selected, as `include` must not be empty
#   test-legs      the number of selected legs
#   required-legs  their check names as a JSON array, for the gate
#   may-skip       the jobs that do not run, space-separated
#
# and says why on stdout and in $GITHUB_STEP_SUMMARY.
#
# bash 3.2 compatible: it is what macOS runs as `bash`.

set -o pipefail

usage() {
    echo "usage: $0 --event NAME --matrix FILE [--pull-request FILE]" >&2
    exit 2
}

event=
matrix=
pr=
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] && [ -n "$2" ] || usage
    case $1 in
        --event) event=$2 ;;
        --matrix) matrix=$2 ;;
        --pull-request) pr=$2 ;;
        *) usage ;;
    esac
    shift 2
done
[ -n "$event" ] && [ -n "$matrix" ] && [ -n "$GITHUB_OUTPUT" ] || usage

fail() {
    echo "::error title=Plan::$1"
    exit 1
}

leg_groups="nightly beta stable macos windows"
jobs="test test-libclang examples sanitizer thread-sanitizer force-wrapper-generation force-wrapper-generation-nightly msrv-fixtures"
known="ci:all ci:quick ci:nightly ci:beta ci:stable ci:macos ci:windows ci:libclang ci:examples ci:sanitizer ci:thread-sanitizer ci:forced-wrappers"

nl='
'
set -f

# Without a readable matrix no plan can name every leg, so this fails the run.
jq -e --arg groups "$leg_groups" '
    ($groups | split(" ")) as $known
    | type == "array" and length > 0
      and all(.[]; type == "object"
          and (.group | type) == "string" and (.group as $g | any($known[]; . == $g))
          and (.rust | type) == "string" and (.rust | length) > 0
          # Values that jq and the workflow expressions would name differently.
          and ((has("name") | not) or ((.name | type) == "string" and (.name | length) > 0))
          and ((has("runner") | not) or ((.runner | type) == "string" and (.runner | length) > 0))
          and (has("shards") == has("shard"))
          and ((has("shards") | not) or ([.shard, .shards] | all(type == "number" and . >= 1 and . == floor))))
' "$matrix" > /dev/null 2>&1 || fail "$matrix is not a non-empty array of legs of known groups with usable names, runners and shards"

# The labels that start with ci:, compared loosely so that a near miss counts
# as an unknown label rather than as no label at all.
read_pr() {
    jq -c --arg known "$known" '
        if type == "object" and (.user | type) == "object" and (.user.login | type) == "string"
            and (.labels | type) == "array"
            and all(.labels[]; type == "object" and (.name | type) == "string")
        then
            ($known | split(" ")) as $known
            | [.labels[].name] as $names
            | [$names[] | select(ascii_downcase | gsub("\\s"; "") | startswith("ci:"))] as $ci
            | {
                author: .user.login,
                labels: $names,
                dependencies: any($names[]; ascii_downcase | gsub("\\s"; "") == "dependencies"),
                ci: $ci,
                unknown: [$ci[] | select(. as $n | any($known[]; . == $n) | not)]
            }
        else error("unexpected pull request JSON") end
    ' "$pr"
}

all=
reason=
facts=
if [ "$event" != pull_request ]; then
    all=yes
    reason="the run is for a $event event, not a pull request"
elif [ -z "$pr" ] || [ ! -f "$pr" ] || ! facts=$(read_pr 2> /dev/null) || [ -z "$facts" ]; then
    all=yes
    reason="the pull request's labels could not be read"
elif [ "$(printf '%s' "$facts" | jq -r '.author')" = "dependabot[bot]" ]; then
    all=yes
    reason="dependabot opened the pull request"
elif [ "$(printf '%s' "$facts" | jq -r '.dependencies')" != false ]; then
    all=yes
    reason="the pull request has the dependencies label"
elif [ "$(printf '%s' "$facts" | jq -r '.unknown | length')" != 0 ]; then
    all=yes
    reason="the pull request has unknown ci: labels $(printf '%s' "$facts" | jq -c '.unknown')"
elif [ "$(printf '%s' "$facts" | jq -r '.ci | length')" = 0 ]; then
    all=yes
    reason="the pull request has no ci: label"
elif [ "$(printf '%s' "$facts" | jq -r '.ci | any(. == "ci:all")')" != false ]; then
    all=yes
    reason="the pull request has ci:all"
fi

selected_groups=
selected_jobs=
if [ -n "$all" ]; then
    selected_groups=$leg_groups
    selected_jobs=$jobs
else
    # Every ci: label is a known one by now.
    tokens=$(printf '%s' "$facts" | jq -r '.ci[] | ltrimstr("ci:")') || fail "Could not read the ci: labels"
    [ -n "$tokens" ] || fail "No ci: labels left to read"
    IFS=$nl
    for token in $tokens; do
        case $token in
            nightly | beta | macos | windows) selected_groups="$selected_groups $token" ;;
            stable) selected_groups="$selected_groups stable" selected_jobs="$selected_jobs msrv-fixtures" ;;
            libclang) selected_jobs="$selected_jobs test-libclang" ;;
            examples) selected_jobs="$selected_jobs examples" ;;
            sanitizer) selected_jobs="$selected_jobs sanitizer" ;;
            thread-sanitizer) selected_jobs="$selected_jobs thread-sanitizer" ;;
            forced-wrappers) selected_jobs="$selected_jobs force-wrapper-generation force-wrapper-generation-nightly" ;;
            quick) ;;
            *) fail "No rule for ci:$token" ;;
        esac
    done
    unset IFS
fi

legs=$(jq -c --arg groups "$selected_groups" '
    ($groups | split(" ") | map(select(length > 0))) as $s
    | map(select(.group as $g | any($s[]; . == $g)))
' "$matrix") || fail "Could not select the legs from $matrix"
leg_count=$(printf '%s' "$legs" | jq length) || fail "Could not count the selected legs"
# The check names, as the `test` job's `name:` spells them.
names=$(printf '%s' "$legs" | jq -c '
    map("Test " + (.name // ("Rust " + .rust))
        + (if .shards then " (\(.shard)/\(.shards))" else "" end))
') || fail "Could not name the selected legs"
if [ "$leg_count" -gt 0 ]; then
    selected_jobs="test $selected_jobs"
    test_matrix=$legs
else
    test_matrix='[{"placeholder":true}]'
fi

listed() {
    case " $2 " in
        *" $1 "*) return 0 ;;
        *) return 1 ;;
    esac
}

may_skip=
runs=
for job in $jobs; do
    if listed "$job" "$selected_jobs"; then
        runs="$runs $job"
    else
        may_skip="$may_skip $job"
    fi
done
may_skip=${may_skip# }
runs=${runs# }

{
    if [ -n "$all" ]; then echo "all=true"; else echo "all=false"; fi
    for job in $jobs; do
        if listed "$job" "$runs"; then echo "$job=true"; else echo "$job=false"; fi
    done
    echo "test-matrix=$test_matrix"
    echo "test-legs=$leg_count"
    echo "required-legs=$names"
    echo "may-skip=$may_skip"
} >> "$GITHUB_OUTPUT" || fail "Could not write to $GITHUB_OUTPUT"

# Every line starts with a fixed word: a label name at the start of a line
# could read as a workflow command.
if [ -n "$all" ]; then
    explanation="Everything runs: $reason."
else
    explanation="Runs what the labels choose: $(printf '%s' "$facts" | jq -c '.ci')."
fi
explanation="$explanation
Runs: ${runs:-only the jobs that always run}
Test legs: $leg_count ($(printf '%s' "$legs" | jq -r '[.[].group] | unique | join(", ")'))
Skipped: ${may_skip:-nothing}"
printf '%s\n' "$explanation"
if [ -n "$GITHUB_STEP_SUMMARY" ]; then
    {
        echo "### Plan"
        printf '%s\n' "$explanation" | sed 's/^/- /'
    } >> "$GITHUB_STEP_SUMMARY"
fi
