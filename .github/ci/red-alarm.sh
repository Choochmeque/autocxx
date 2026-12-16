#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Keeps one open issue per workflow while that workflow is red:
#
#   red-alarm.sh
#
# reading RESULT (success, failure, cancelled or skipped), WORKFLOW_NAME,
# RUN_URL, EVENT_NAME and SHA from the environment; gh takes the repository
# and token from GH_REPO and GH_TOKEN. A failure opens the issue, or comments
# on the open one; a success comments on it and closes it. Anything else
# says nothing either way.
#
# bash 3.2 compatible: it is what macOS runs as `bash`.

set -o pipefail

label=ci-red

for var in RESULT WORKFLOW_NAME RUN_URL EVENT_NAME SHA; do
    if [ -z "${!var}" ]; then
        echo "::error title=Red alarm::$var is not set"
        exit 2
    fi
done

case $RESULT in
    success | failure) ;;
    *)
        echo "$WORKFLOW_NAME: $RESULT, nothing to report."
        exit 0
        ;;
esac

title="$WORKFLOW_NAME is failing on main"
facts="Run: $RUN_URL
Event: $EVENT_NAME
Commit: $SHA"

issues=$(gh issue list --state open --label "$label" --limit 100 --json number,title) || exit 1
numbers=$(printf '%s' "$issues" |
    jq -r --arg title "$title" '.[] | select(.title == $title) | .number') || exit 1
number=${numbers%%[!0-9]*}

if [ "$RESULT" = failure ]; then
    if [ -n "$number" ]; then
        gh issue comment "$number" --body "Still failing.

$facts" || exit 1
        echo "Commented on #$number."
    else
        gh label create "$label" --force --color B60205 \
            --description "A scheduled or main CI run is failing" || exit 1
        gh issue create --title "$title" --label "$label" --body "$WORKFLOW_NAME failed.

$facts

This issue gets a comment on every further failure and closes on the next green run." || exit 1
    fi
elif [ -n "$numbers" ]; then
    # Two runs failing at once can each have opened one.
    for n in $numbers; do
        gh issue close "$n" --comment "Green again.

$facts" || exit 1
        echo "Closed #$n."
    done
else
    echo "$WORKFLOW_NAME: green, no open issue."
fi
