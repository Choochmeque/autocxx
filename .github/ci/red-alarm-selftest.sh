#!/usr/bin/env bash
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Checks red-alarm.sh against a stand-in for gh: a failure opens one issue
# per workflow or comments on it, a success closes it, anything else touches
# nothing, and a failing gh fails the script.

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/red-alarm-selftest.XXXXXX") || exit 1
mkdir "$work/bin"
cat > "$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
# One line per call: bodies span several.
printf "%s\n" "$(printf "%s" "$*" | tr "\n" " ")" >> "$GH_LOG"
case "$1 $2" in "$FAKE_GH_FAIL") exit 1 ;; esac
case "$1 $2" in
    "issue list") cat "$FAKE_ISSUES" ;;
esac
exit 0
EOF
chmod +x "$work/bin/gh"

none='[]'
open='[{"number":7,"title":"Fuzz is failing on main"},{"number":9,"title":"CI is failing on main"},{"number":11,"title":"CI is failing on main, again"}]'

failures=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected $3, got $2"
        failures=$((failures + 1))
    fi
}

# alarm RESULT ISSUES_JSON; leaves gh's arguments in $work/log.
alarm() {
    : > "$work/log"
    printf '%s' "$2" > "$work/issues.json"
    RESULT=$1 WORKFLOW_NAME=CI RUN_URL=https://example.invalid/runs/42 EVENT_NAME=schedule SHA=abc123 \
        GH_LOG="$work/log" FAKE_ISSUES="$work/issues.json" PATH="$work/bin:$PATH" \
        bash "$here/red-alarm.sh" > "$work/out" 2>&1
}
calls() {
    grep -c -e "^$1" "$work/log"
}
writes() {
    grep -c -v -e '^issue list ' "$work/log"
}

alarm failure "$none"
check "a failure with no open issue succeeds" "$?" 0
check "and makes sure of the label" "$(calls 'label create ci-red --force')" 1
check "and opens the issue" "$(calls 'issue create --title CI is failing on main --label ci-red')" 1
check "with the run in it" "$(grep -c 'runs/42' "$work/log")" 1
check "and nothing else" "$(writes)" 2

alarm failure "$open"
check "a failure with an open issue succeeds" "$?" 0
check "and comments on that workflow's issue" "$(calls 'issue comment 9 ')" 1
check "and writes nothing else" "$(writes)" 1

alarm success "$open"
check "a success with an open issue succeeds" "$?" 0
check "and closes it with a comment" "$(calls 'issue close 9 --comment Green again')" 1
check "and writes nothing else" "$(writes)" 1

alarm success '[{"number":12,"title":"CI is failing on main"},{"number":7,"title":"Fuzz is failing on main"},{"number":9,"title":"CI is failing on main"}]'
check "a success with two open issues succeeds" "$?" 0
check "and closes both" "$(calls 'issue close 12 ')$(calls 'issue close 9 ')" 11
check "and leaves another workflow's alone" "$(writes)" 2

alarm failure '[{"number":12,"title":"CI is failing on main"},{"number":9,"title":"CI is failing on main"}]'
check "a failure with two open issues comments on the first only" "$(calls 'issue comment 12 ')$(writes)" 11

alarm success '[{"number":7,"title":"Fuzz is failing on main"}]'
check "a success with only another workflow's issue succeeds" "$?" 0
check "and writes nothing" "$(writes)" 0

alarm success "$none"
check "a success with no open issue succeeds" "$?" 0
check "and writes nothing" "$(writes)" 0

for result in cancelled skipped ''; do
    alarm "$result" "$open"
    check "result '$result' does nothing" "$(grep -c . "$work/log")" 0
done
check "but an empty one is refused" "$(alarm '' "$open"; echo $?)" 2

for fail in "issue list" "label create" "issue create"; do
    FAKE_GH_FAIL=$fail alarm failure "$none"
    check "a failing gh $fail fails" "$?" 1
done
FAKE_GH_FAIL="issue comment" alarm failure "$open"
check "a failing gh issue comment fails" "$?" 1
FAKE_GH_FAIL="issue close" alarm success "$open"
check "a failing gh issue close fails" "$?" 1

alarm failure 'not json'
check "an unreadable issue list fails" "$?" 1
check "and writes nothing" "$(writes)" 0

rm -rf "$work"
if [ $failures -ne 0 ]; then
    echo "$failures checks failed"
    exit 1
fi
echo "all checks passed"
