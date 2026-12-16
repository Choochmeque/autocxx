#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Decides the workflow's single required check:
#
#   gate.sh WORKFLOW_FILE GATE_JOB_ID --jobs FILE [--may-skip ID]... [--exclude ID]...
#           [--plan ID]
#
# with the gate job's `needs` context, as JSON, in $NEEDS, and the run
# attempt's jobs from the API in FILE, one JSON object per line. Passes only
# when every needed job succeeded, or was skipped and is named by --may-skip;
# when every finished job in FILE, matrix legs included, succeeded or was
# skipped; and when every job in WORKFLOW_FILE but the gate and the --exclude
# ids is needed. A job added to the workflow without being added to the
# gate's needs fails it.
#
# With --plan, the needed job ID is plan.sh's: once it succeeded, the ids in
# its `may-skip` output may also be skipped, and every check name in its
# `required-legs` output must show in FILE as finished with success. Had it
# not succeeded, it fails the gate itself and adds nothing.
#
# Job ids are the keys at exactly two spaces of indent under the top-level
# `jobs:` key; no YAML parser is assumed on the runner.
#
# bash 3.2 compatible: it is what macOS runs as `bash`.

set -o pipefail

usage() {
    echo "usage: $0 WORKFLOW_FILE GATE_JOB_ID --jobs FILE [--may-skip ID]... [--exclude ID]... [--plan ID]" >&2
    exit 2
}

[ $# -ge 2 ] || usage
workflow=$1
gate=$2
shift 2
jobs=
may_skip=
exclude=
plan=
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] && [ -n "$2" ] || usage
    case $1 in
        --jobs) jobs=$2 ;;
        --may-skip) may_skip="$may_skip$2
" ;;
        --exclude) exclude="$exclude$2
" ;;
        --plan) plan=$2 ;;
        *) usage ;;
    esac
    shift 2
done
[ -n "$jobs" ] || usage

problems=

problem() {
    problems="$problems$1
"
    echo "::error title=CI passed::$1"
}

listed() {
    printf '%s' "$2" | grep -q -x -F -e "$1"
}

# Prints the job ids, one per line, or "!" and a problem. Inside `jobs:` a
# column-0 line must be the next top-level key; anything else unexpected at
# column 0 to 2 is a problem.
job_ids() {
    awk '
        /^jobs:[ \t]*(#.*)?$/ { injobs = 1; seen = 1; next }
        !injobs { next }
        /^[ \t]*(#.*)?$/ { next }
        /^[^ ]/ {
            if ($0 ~ /^[A-Za-z_][A-Za-z0-9_-]*:([ \t]|$)/) { injobs = 0; next }
            print "!Unreadable line " NR " under jobs: " $0
            next
        }
        /^ [^ ]/ { print "!Unreadable line " NR " under jobs: " $0; next }
        /^  [^ ]/ {
            if (match($0, /^  [A-Za-z_][A-Za-z0-9_-]*:([ \t]|$)/)) {
                id = substr($0, 3, RLENGTH - 2)
                sub(/:.*/, "", id)
                print id
            } else {
                print "!Unreadable line " NR " under jobs: " $0
            }
        }
        END { if (!seen) print "!No top-level jobs: key" }
    ' "$1"
}

# Loops split on newlines only, without here-documents: bash 3.2 backs those
# with a temporary file, and a loop that silently reads nothing must not pass.
nl='
'
set -f
IFS=$nl

ids=
if [ ! -f "$workflow" ]; then
    problem "No workflow file $workflow"
else
    scanned=$(job_ids "$workflow") || problem "Could not scan $workflow"
    for line in $scanned; do
        case $line in
            "!"*) problem "${line#!} in $workflow" ;;
            *) ids="$ids$line$nl" ;;
        esac
    done
    [ -n "$ids" ] || problem "No job ids found in $workflow"
fi
id_count=$(printf '%s' "$ids" | grep -c .)
if [ -n "$ids" ] && ! listed "$gate" "$ids"; then
    problem "The gate job $gate is not in $workflow"
fi

needed=
needs_count=0
if ! printf '%s' "$NEEDS" | jq -e 'type == "object" and length > 0' > /dev/null 2>&1; then
    problem "The needs context is not a non-empty JSON object"
else
    needs_count=$(printf '%s' "$NEEDS" | jq length) || problem "The needs context could not be counted"
    needed=$(printf '%s' "$NEEDS" | jq -r 'to_entries[] | "\(.key) \(.value.result)"') ||
        problem "The needs context could not be read"
fi
needed_ids=$(printf '%s' "$needed" | cut -d ' ' -f 1)

required_legs=
if [ -n "$plan" ]; then
    plan_result=$(printf '%s' "$NEEDS" | jq -r --arg p "$plan" '.[$p].result | strings' 2> /dev/null)
    if [ -z "$plan_result" ]; then
        problem "The plan job $plan is not needed"
    elif [ "$plan_result" = success ]; then
        extra=$(printf '%s' "$NEEDS" | jq -r --arg p "$plan" '
            .[$p].outputs["may-skip"] // "" | strings | split(" ")[] | select(length > 0)
            | if test("^[A-Za-z_][A-Za-z0-9_-]*$") then . else "!" + @json end') ||
            problem "The may-skip output of $plan could not be read"
        for id in $extra; do
            case $id in
                "!"*) problem "The may-skip output of $plan names ${id#!}, which is no job id" ;;
                *) may_skip="$may_skip$id$nl" ;;
            esac
        done
        required_legs=$(printf '%s' "$NEEDS" | jq -c -e --arg p "$plan" '
            .[$p].outputs["required-legs"] | strings | fromjson
            | select(type == "array" and all(.[]; type == "string" and length > 0))') ||
            problem "The required-legs output of $plan is not a JSON array of names"
        # The outputs must agree with each other.
        printf '%s' "$NEEDS" | jq -e --arg p "$plan" '
            .[$p].outputs as $o
            | ($o["may-skip"] // "" | split(" ") | map(select(length > 0))) as $skip
            | all($skip[]; $o[.] == "false")
              and ($o["test-legs"] == ($o["required-legs"] | fromjson | length | tostring))' > /dev/null 2>&1 ||
            problem "The outputs of $plan contradict each other"
    fi
fi

counted=0
for entry in $needed; do
    id=${entry%% *}
    result=${entry#* }
    counted=$((counted + 1))
    case $result in
        success) ;;
        skipped)
            listed "$id" "$may_skip" || problem "$id was skipped, which only --may-skip allows"
            ;;
        *) problem "$id: $result" ;;
    esac
    if [ -n "$ids" ] && ! listed "$id" "$ids"; then
        problem "$id is needed but not a job in $workflow"
    fi
done

visited=0
for id in $ids; do
    visited=$((visited + 1))
    [ "$id" = "$gate" ] && continue
    listed "$id" "$exclude" && continue
    listed "$id" "$needed_ids" ||
        problem "$id is a job in $workflow but not in the needs of $gate"
done

# Every leg of every matrix, which `needs` only reports in aggregate.
legs_checked=
if [ ! -f "$jobs" ]; then
    problem "No job listing $jobs"
elif ! jq -e -s 'length > 0 and all(.[]; type == "object")' "$jobs" > /dev/null 2>&1; then
    problem "The job listing $jobs is not a non-empty series of JSON objects"
else
    bad=$(jq -r -s '.[] | select(.status == "completed" and (.conclusion | IN("success", "skipped") | not))
        | "\(.name): \(.conclusion)"' "$jobs") || problem "The job listing $jobs could not be read"
    for leg in $bad; do
        problem "$leg"
    done
    done_count=$(jq -s '[.[] | select(.status == "completed" and (.conclusion | IN("success", "skipped")))] | length' "$jobs") ||
        problem "The job listing $jobs could not be counted"
    if [ "${done_count:-0}" -lt "$needs_count" ]; then
        problem "The job listing shows ${done_count:-0} finished jobs, fewer than the $needs_count needed"
    fi
    if [ -n "$required_legs" ]; then
        missing=$(jq -r -s --argjson required "$required_legs" '. as $listed | $required[]
            | select(. as $n | any($listed[]; .name == $n and .status == "completed" and .conclusion == "success") | not)
            | @json' "$jobs") || problem "The job listing $jobs could not be matched against the required legs"
        for leg in $missing; do
            problem "The required leg $leg did not finish with success"
        done
    fi
    legs_checked=yes
fi

if [ -z "$problems" ] && [ "$counted" -gt 0 ] && [ "$counted" -eq "$needs_count" ] &&
    [ "$visited" -gt 0 ] && [ "$visited" -eq "$id_count" ] && [ -n "$legs_checked" ]; then
    echo "All $counted jobs $gate needs passed, and it needs every job in $workflow."
    exit 0
fi
[ -n "$problems" ] ||
    problem "Checked $counted of $needs_count needed jobs and $visited of $id_count jobs in $workflow"
if [ -n "$GITHUB_STEP_SUMMARY" ]; then
    {
        echo "### CI passed: no"
        printf '%s' "$problems" | sed 's/^/- /'
    } >> "$GITHUB_STEP_SUMMARY"
fi
exit 1
