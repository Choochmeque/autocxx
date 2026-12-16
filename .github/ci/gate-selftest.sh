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

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
