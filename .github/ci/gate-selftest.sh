#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Checks gate.sh against stand-in workflows and needs contexts, and its job id
# extraction against the real ci.yml.

here=$(cd "$(dirname "$0")" && pwd)
real=$here/../workflows/ci.yml
work=$(mktemp -d "${TMPDIR:-/tmp}/gate-selftest.XXXXXX") || exit 1

cat > "$work/flow.yml" <<'EOF'
name: Stand-in

on:
  push:

jobs:
  # A comment at the jobs' indent.
  build:
    name: Build
    steps:
      - run: |
          echo "  not-a-job: no"

  lint-it:
    runs-on: ubuntu-latest
  gate:
    needs: [build, lint-it]
  alarm:
    needs: gate

env:
  after: jobs
EOF
# A column-0 line that is no top-level key, before a later job.
awk '/^  lint-it:/ { print "}" } 1' "$work/flow.yml" > "$work/brace.yml"
awk '/^  lint-it:/ { print " stray: 1" } 1' "$work/flow.yml" > "$work/onespace.yml"
printf 'name: No jobs\n\non:\n  push:\n' > "$work/nojobs.yml"
printf 'jobs:\n\n# nothing\n' > "$work/empty.yml"

failures=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected $3, got $2"
        failures=$((failures + 1))
    fi
}

# leg NAME STATUS [CONCLUSION]: one job of the API listing.
leg() {
    printf '{"id":1,"name":"%s","status":"%s","conclusion":%s}\n' "$1" "$2" "${3:-null}"
}
{ leg Build completed '"success"'; leg "Lint (1/2)" completed '"success"'
  leg "Lint (2/2)" completed '"success"'; leg Gate in_progress; } > "$work/jobs.ok"

# gate NEEDS WORKFLOW ARGS...; leaves the output in $work/out. The listing is
# $JOBS, by default every leg succeeding.
gate() {
    NEEDS=$1 GITHUB_STEP_SUMMARY="$work/summary" bash "$here/gate.sh" "$2" gate \
        --jobs "${JOBS:-$work/jobs.ok}" "${@:3}" > "$work/out" 2>&1
}
errors() {
    grep -c '^::error title=CI passed::' "$work/out"
}

ok='{"build":{"result":"success","outputs":{}},"lint-it":{"result":"success","outputs":{}}}'
with() {
    printf '{"build":{"result":"success"},"lint-it":{"result":"%s"}}' "$1"
}

gate "$ok" "$work/flow.yml" --exclude alarm
check "every job succeeding passes" "$?" 0
check "and says how many" "$(grep -c '^All 2 jobs gate needs passed' "$work/out")" 1

gate "$(with failure)" "$work/flow.yml" --exclude alarm
check "a failed job fails" "$?" 1
check "and is named" "$(grep -c '::lint-it: failure$' "$work/out")" 1
check "and goes in the summary" "$(grep -c '^- lint-it: failure$' "$work/summary")" 1

gate "$(with cancelled)" "$work/flow.yml" --exclude alarm
check "a cancelled job fails" "$?" 1

gate "$(with skipped)" "$work/flow.yml" --exclude alarm
check "a skipped job fails" "$?" 1
check "and is named" "$(grep -c 'lint-it was skipped' "$work/out")" 1

gate "$(with skipped)" "$work/flow.yml" --exclude alarm --may-skip lint-it
check "a skipped job that may skip passes" "$?" 0

gate "$(with failure)" "$work/flow.yml" --exclude alarm --may-skip lint-it
check "a failed job that may skip fails" "$?" 1

gate '{"build":{"result":"success"}}' "$work/flow.yml" --exclude alarm
check "a job missing from the needs fails" "$?" 1
check "and is named" "$(grep -c 'lint-it is a job in .* but not in the needs of gate' "$work/out")" 1

gate "$ok" "$work/flow.yml"
check "an alarm missing from the needs without --exclude fails" "$?" 1

gate '{"build":{"result":"success"},"lint-it":{"result":"success"},"ghost":{"result":"success"}}' \
    "$work/flow.yml" --exclude alarm
check "a needed job the file does not show fails" "$?" 1

gate "$ok" "$work/flow.yml" --exclude alarm --may-skip
check "a flag without its id is refused" "$?" 2

for needs in '' '{}' '[]' '{"build":' 'null'; do
    gate "$needs" "$work/flow.yml" --exclude alarm
    check "needs '$needs' fails" "$?" 1
done

gate "$ok" "$work/nojobs.yml"
check "a file without jobs fails" "$?" 1
check "and says so" "$(grep -c 'No top-level jobs: key' "$work/out")" 1

gate "$ok" "$work/empty.yml"
check "a file with no job ids fails" "$?" 1

gate "$ok" "$work/missing.yml"
check "a missing file fails" "$?" 1

gate "$ok" "$work/brace.yml" --exclude alarm
check "a column-0 line under jobs that is no key fails" "$?" 1
check "and is named" "$(grep -c 'Unreadable line .*: }' "$work/out")" 1

gate "$ok" "$work/onespace.yml" --exclude alarm
check "a line indented by one space under jobs fails" "$?" 1

{ cat "$work/jobs.ok"; leg "Lint (3/3)" completed '"cancelled"'; } > "$work/jobs.cancelled"
JOBS="$work/jobs.cancelled" gate "$ok" "$work/flow.yml" --exclude alarm
check "a cancelled leg fails although its job succeeded" "$?" 1
check "and is named" "$(grep -c '::Lint (3/3): cancelled$' "$work/out")" 1

{ cat "$work/jobs.ok"; leg "Lint (3/3)" completed '"timed_out"'; } > "$work/jobs.timeout"
JOBS="$work/jobs.timeout" gate "$ok" "$work/flow.yml" --exclude alarm
check "a timed-out leg fails" "$?" 1

{ cat "$work/jobs.ok"; leg Alarm queued; leg Other in_progress; } > "$work/jobs.running"
JOBS="$work/jobs.running" gate "$ok" "$work/flow.yml" --exclude alarm
check "unfinished jobs are ignored" "$?" 0

{ leg Build completed '"success"'; leg Gate in_progress; } > "$work/jobs.short"
JOBS="$work/jobs.short" gate "$ok" "$work/flow.yml" --exclude alarm
check "fewer finished jobs than needed ones fails" "$?" 1

: > "$work/jobs.empty"
echo 'not json' > "$work/jobs.garbage"
echo '[]' > "$work/jobs.array"
for listing in empty garbage array missing; do
    JOBS="$work/jobs.$listing" gate "$ok" "$work/flow.yml" --exclude alarm
    check "a listing that is $listing fails" "$?" 1
done

NEEDS="$ok" GITHUB_STEP_SUMMARY='' bash "$here/gate.sh" "$work/flow.yml" gate --exclude alarm > "$work/out" 2>&1
check "no --jobs is refused" "$?" 2

TMPDIR="$work/nowhere" gate "$(with failure)" "$work/flow.yml" --exclude alarm
check "a failure fails with no usable temporary directory" "$?" 1

# The real workflow: every job but the gate and the alarm, all succeeding.
real_ids=$(awk '/^jobs:/ { j = 1; next } j && /^[^ #]/ { j = 0 } j && /^  [a-z]/ { sub(/:.*/, ""); sub(/^  /, ""); print }' "$real")
needs=$(printf '%s\n' "$real_ids" | grep -v -x -e ci-passed -e red-alarm |
    jq -R -s -c 'split("\n") | map(select(length > 0)) | map({key: ., value: {result: "success"}}) | from_entries')
printf '%s' "$needs" | jq -c 'keys[] | {name: ., status: "completed", conclusion: "success"}' > "$work/jobs.real"
NEEDS=$needs GITHUB_STEP_SUMMARY='' bash "$here/gate.sh" "$real" ci-passed --jobs "$work/jobs.real" --exclude red-alarm > "$work/out" 2>&1
check "the real ci.yml passes with every job succeeding" "$?" 0
check "and counts every job" "$(grep -c "^All $(printf "%s" "$needs" | jq length) jobs ci-passed needs" "$work/out")" 1
check "the real ci.yml shows at least 15 jobs" \
    "$([ "$(printf '%s\n' "$real_ids" | grep -c .)" -ge 15 ] && echo yes)" yes
for id in ci-passed red-alarm test public-api; do
    check "the real ci.yml has $id" "$(printf "%s\n" "$real_ids" | grep -c -x -e "$id")" 1
done
NEEDS=$(printf '%s' "$needs" | jq -c 'del(.doc)') GITHUB_STEP_SUMMARY='' \
    bash "$here/gate.sh" "$real" ci-passed --jobs "$work/jobs.real" --exclude red-alarm > "$work/out" 2>&1
check "the real ci.yml without doc in the needs fails" "$?" 1
check "and names doc" "$(grep -c 'doc is a job in .* but not in the needs' "$work/out")" 1

# --plan: a stand-in with a plan job and a heavy job it may leave out.
printf '%s\n' 'jobs:' '  plan:' '    name: Plan' '  build:' '    name: Build' \
    '  heavy:' '    needs: [plan]' '  gate:' '    needs: [plan, build, heavy]' > "$work/plan.yml"
{ leg Plan completed '"success"'; leg Build completed '"success"'
  leg "Heavy (1/2)" completed '"success"'; leg "Heavy (2/2)" completed '"success"'
  leg Gate in_progress; } > "$work/jobs.plan"
# pneeds PLAN_RESULT HEAVY_RESULT OUTPUTS_JSON
# Outputs not given are filled in to agree with may-skip and required-legs.
pneeds() {
    jq -n -c --arg p "$1" --arg h "$2" --argjson o "$3" '
        ([($o["may-skip"] // "" | strings | split(" ")[] | select(length > 0)) | {key: ., value: "false"}]
            | from_entries) as $false
        | (try {"test-legs": ($o["required-legs"] | fromjson | length | tostring)} catch {}) as $legs
        | {plan: {result: $p, outputs: ($false + $legs + $o)}, build: {result: "success"}, heavy: {result: $h}}'
}
two='"[\"Heavy (1/2)\",\"Heavy (2/2)\"]"'
pgate() {
    JOBS="${JOBS:-$work/jobs.plan}" gate "$(pneeds "$1" "$2" "$3")" "$work/plan.yml" --plan plan "${@:4}"
}

pgate success skipped '{"may-skip":"heavy","required-legs":"[]"}'
check "plan: a job the plan left out may skip" "$?" 0
pgate success skipped '{"may-skip":"other heavy","required-legs":"[]"}'
check "plan: among others" "$?" 0
pgate success skipped '{"may-skip":"","required-legs":"[]"}'
check "plan: a job the plan kept may not skip" "$?" 1
check "and is named" "$(grep -c 'heavy was skipped' "$work/out")" 1
pgate success skipped '{"required-legs":"[]"}'
check "plan: no may-skip output skips nothing" "$?" 1
pgate success success '{"may-skip":"heavy","required-legs":"[]"}'
check "plan: a job that may skip can still run" "$?" 0
pgate success failure '{"may-skip":"heavy","required-legs":"[]"}'
check "plan: a job that may skip may not fail" "$?" 1
for result in failure cancelled skipped; do
    pgate "$result" skipped '{"may-skip":"heavy","required-legs":"[]"}'
    check "plan $result: fails although its outputs say heavy may skip" "$?" 1
    check "and heavy is named" "$(grep -c 'heavy was skipped' "$work/out")" 1
    pgate "$result" skipped '{}'
    check "plan $result, without outputs: fails" "$?" 1
done
pgate success skipped '{"may-skip":"heavy x;y","required-legs":"[]"}'
check "plan: a may-skip that is no job id fails" "$?" 1
check "and is named" "$(grep -c 'names "x;y", which is no job id' "$work/out")" 1
for required in '{}' '{"may-skip":"heavy"}' '{"may-skip":"heavy","required-legs":"no"}' \
    '{"may-skip":"heavy","required-legs":"[1]"}' '{"may-skip":"heavy","required-legs":"[\"\"]"}' \
    '{"may-skip":"heavy","required-legs":"{}"}' '{"may-skip":"heavy","required-legs":["x"]}'; do
    pgate success skipped "$required"
    check "plan outputs $required fail" "$?" 1
done
pgate success success "{\"may-skip\":\"\",\"required-legs\":$two}"
check "plan: every required leg passing passes" "$?" 0
pgate success skipped '{"may-skip":"heavy","required-legs":"[]","heavy":"true"}'
check "plan: a may-skip job its own output says runs fails" "$?" 1
check "and says so" "$(grep -c 'outputs of plan contradict each other' "$work/out")" 1
pgate success skipped '{"may-skip":"heavy","required-legs":"[]","heavy":""}'
check "plan: a may-skip job with an empty output fails" "$?" 1
pgate success skipped '{"may-skip":"heavy","required-legs":"[]","test-legs":"4"}'
check "plan: fewer required legs than test-legs fails" "$?" 1
pgate success success "{\"may-skip\":\"\",\"required-legs\":$two,\"test-legs\":\"\"}"
check "plan: an empty test-legs fails" "$?" 1
{ leg Plan completed '"success"'; leg Build completed '"success"'; leg "Heavy (1/2)" completed '"success"'
  leg "Heavy" completed '"success"'; leg Gate in_progress; } > "$work/jobs.oneleg"
JOBS="$work/jobs.oneleg" pgate success success "{\"may-skip\":\"\",\"required-legs\":$two}"
check "plan: a required leg missing fails" "$?" 1
check "and is named" "$(grep -c 'required leg "Heavy (2/2)" did not finish' "$work/out")" 1
{ cat "$work/jobs.oneleg"; leg "Heavy (2/2)" in_progress; } > "$work/jobs.running-leg"
JOBS="$work/jobs.running-leg" pgate success success "{\"may-skip\":\"\",\"required-legs\":$two}"
check "plan: a required leg still running fails" "$?" 1
{ cat "$work/jobs.oneleg"; leg "Heavy (2/2)" completed '"skipped"'; } > "$work/jobs.skipped-leg"
JOBS="$work/jobs.skipped-leg" pgate success success "{\"may-skip\":\"\",\"required-legs\":$two}"
check "plan: a required leg skipped fails" "$?" 1
gate "$(pneeds success success '{"may-skip":"","required-legs":"[]"}')" "$work/plan.yml" --plan nothing
check "plan: a plan job that is not needed fails" "$?" 1
gate "$(pneeds success success '{"may-skip":"","required-legs":"[]"}')" "$work/plan.yml" --plan
check "plan: --plan without its id is refused" "$?" 2

# The real ci.yml with the real plan: everything outside pull requests; for
# ci:quick, the jobs it leaves out skipped.
real_plan() {
    : > "$work/plan.out"
    GITHUB_OUTPUT="$work/plan.out" GITHUB_STEP_SUMMARY='' bash "$here/plan.sh" --matrix "$here/test-matrix.json" \
        "$@" > /dev/null 2>&1 || echo "plan.sh failed"
    plan_outputs=$(jq -R -s -c 'split("\n") | map(select(length > 0) | capture("^(?<key>[^=]+)=(?<value>.*)$"))
        | from_entries' "$work/plan.out")
    plan_needs=$(printf '%s' "$needs" | jq -c --argjson o "$plan_outputs" '.plan.outputs = $o
        | reduce ($o["may-skip"] | split(" ")[] | select(length > 0)) as $id (.; .[$id].result = "skipped")')
    { printf '%s' "$plan_needs" | jq -c 'to_entries[] | {name: .key, status: "completed", conclusion: .value.result}'
      printf '%s' "$plan_outputs" | jq -c '.["required-legs"] | fromjson[] | {name: ., status: "completed", conclusion: "success"}'
    } > "$work/jobs.real-plan"
}
real_gate() {
    NEEDS=$1 GITHUB_STEP_SUMMARY='' bash "$here/gate.sh" "$real" ci-passed --jobs "${2:-$work/jobs.real-plan}" \
        --exclude red-alarm --plan plan "${@:3}" > "$work/out" 2>&1
}
real_plan --event push
check "the real plan names 22 required legs" "$(printf '%s' "$plan_outputs" | jq '.["required-legs"] | fromjson | length')" 22
real_gate "$plan_needs"
check "the real ci.yml passes with the real plan for a push" "$?" 0
grep -v -F '"Test Rust stable (3/4)"' "$work/jobs.real-plan" > "$work/jobs.real-drop"
real_gate "$plan_needs" "$work/jobs.real-drop"
check "and fails without one of its legs" "$?" 1
check "and names it" "$(grep -c 'required leg "Test Rust stable (3/4)" did not finish' "$work/out")" 1
real_gate "$(printf '%s' "$plan_needs" | jq -c '.sanitizer.result = "skipped"')"
check "and fails with a job skipped that it did not leave out" "$?" 1

printf '%s' '{"user":{"login":"someone"},"labels":[{"name":"ci:quick"}]}' > "$work/pr.json"
real_plan --event pull_request --pull-request "$work/pr.json"
check "the real plan for ci:quick leaves out eight jobs" \
    "$(printf '%s' "$plan_outputs" | jq -r '.["may-skip"] | split(" ") | length')" 8
real_gate "$plan_needs"
check "the real ci.yml passes with the real plan for ci:quick" "$?" 0
real_gate "$(printf '%s' "$plan_needs" | jq -c '.plan.result = "failure"')"
check "but not once the plan failed" "$?" 1
real_gate "$(printf '%s' "$plan_needs" | jq -c '.plan = {result: "skipped", outputs: {}}')"
check "nor once it was skipped" "$?" 1
check "and names the jobs it skipped" "$(grep -c 'was skipped, which only --may-skip allows' "$work/out")" 9

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
