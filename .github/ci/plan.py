#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Decides which jobs and matrix legs a run of ci.yml starts.

    plan.py            on a runner: reads the event, writes $GITHUB_OUTPUT
                       and $GITHUB_STEP_SUMMARY
    plan.py what-if    the same decision from facts given as flags
    plan.py self-test  the decision table; also that ci.yml consumes
                       exactly the outputs this script writes

Standard library only, so that it runs anywhere python3 does.
"""

import argparse
import fnmatch
import json
import os
import re
import subprocess
import sys
import urllib.parse

# One unit per job, or per leg of a matrix job. A leg's "matrix" is that leg's
# entry in the job's `include`, unchanged; ci.yml's steps read these keys. A
# leg with "shards" becomes that many entries, each running its share of the
# integration suite through .github/ci/test-shard.sh.
UNITS = [
    {"id": "test:nightly", "job": "test", "matrix": {"rust": "nightly"}},
    {"id": "test:beta", "job": "test", "matrix": {"rust": "beta"}},
    {"id": "test:stable", "job": "test", "matrix": {"rust": "stable"}},
    {"id": "test:macos", "job": "test", "shards": 3,
     "matrix": {"name": "macOS", "rust": "nightly", "os": "macos"}},
    # Disabled upstream in 2022 for never-diagnosed failures
    # (google/autocxx#1134). Turned back on advisorily in 2026, which
    # revealed the cause of eight of its ten failures: nothing told
    # clang to parse headers for a GNU target, so it used Microsoft's
    # standard library and ABI while g++ compiled the generated C++
    # against libstdc++. With that fixed (engine/src/clang_target.rs)
    # the leg ran fully green and the job is blocking like its msvc
    # sibling.
    {"id": "test:windows-gnu", "job": "test", "shards": 3,
     "matrix": {"name": "Windows (gnu)",
                "rust": "nightly-x86_64-pc-windows-gnu", "os": "windows"}},
    {"id": "test:windows-msvc", "job": "test", "shards": 3,
     "matrix": {"name": "Windows (msvc)",
                "rust": "nightly-x86_64-pc-windows-msvc", "os": "windows",
                "flags": "/EHsc"}},
    {"id": "msrv", "job": "msrv"},
    {"id": "test-libclang:19", "job": "test-libclang", "matrix": {"libclang": 19}},
    {"id": "test-libclang:21", "job": "test-libclang", "matrix": {"libclang": 21}},
    {"id": "test-libclang:22", "job": "test-libclang", "matrix": {"libclang": 22}},
    {"id": "test-libclang:23", "job": "test-libclang", "matrix": {"libclang": 23}},
    {"id": "examples:nightly", "job": "examples", "matrix": {"rust": "nightly"}},
    {"id": "examples:beta", "job": "examples", "matrix": {"rust": "beta"}},
    {"id": "examples:stable", "job": "examples", "matrix": {"rust": "stable"}},
    {"id": "examples:macos", "job": "examples",
     "matrix": {"name": "macOS", "rust": "nightly", "os": "macos"}},
    {"id": "examples:windows-gnu", "job": "examples",
     "matrix": {"name": "Windows (gnu)",
                "rust": "nightly-x86_64-pc-windows-gnu", "os": "windows"}},
    # For cxx's build script compiling cxx.cc: it adds no /EH
    # model, and deny_warnings in the examples job's RUSTFLAGS makes
    # its C4530 fatal. autocxx's own Builder passes /EHsc regardless.
    {"id": "examples:windows-msvc", "job": "examples",
     "matrix": {"name": "Windows (msvc)",
                "rust": "nightly-x86_64-pc-windows-msvc", "os": "windows",
                "flags": "/EHsc"}},
    {"id": "sanitizer", "job": "sanitizer"},
    {"id": "force-wrapper-generation", "job": "force-wrapper-generation"},
    {"id": "clippy", "job": "clippy"},
    {"id": "outdated", "job": "outdated"},
    {"id": "fmt", "job": "fmt"},
    {"id": "patch-series", "job": "patch-series"},
    {"id": "doc", "job": "doc"},
    # Not a check: fails on purpose, so that a pull request reduced by
    # ci:minimal cannot look ready to merge.
    {"id": "minimal-notice", "job": "minimal-notice", "notice": True},
]

UNIT_IDS = [u["id"] for u in UNITS]
JOBS = list(dict.fromkeys(u["job"] for u in UNITS))
MATRIX_JOBS = [j for j in JOBS if any("matrix" in u for u in UNITS if u["job"] == j)]

ALL = frozenset(u["id"] for u in UNITS if not u.get("notice"))

# What a pull request runs unless its labels say otherwise.
CORE = frozenset({
    "test:stable", "test:windows-msvc", "force-wrapper-generation",
    "examples:stable", "examples:windows-msvc",
    "clippy", "fmt", "patch-series", "msrv", "doc", "outdated",
})

# The checks that build nothing or build without running tests.
MINIMAL = frozenset({"clippy", "fmt", "patch-series", "msrv", "doc", "outdated"})

# What a pull request touching nothing but documentation runs.
DOCS = frozenset({"fmt", "doc"})

# Pull request labels, each adding units to whatever else is selected. The
# colour and description are what the label is created with; the book's
# contributing page documents each one.
LABELS = {
    "ci:full": ("0052cc", "CI: run every job and leg", ALL),
    "ci:toolchains": ("1d76db", "CI: also test and build the examples on beta and nightly",
                      {"test:beta", "test:nightly", "examples:beta", "examples:nightly"}),
    "ci:libclang": ("1d76db", "CI: also run the integration suite against each pinned libclang",
                    {u["id"] for u in UNITS if u["job"] == "test-libclang"}),
    "ci:windows-gnu": ("1d76db", "CI: also test and build the examples on Windows with GNU",
                       {"test:windows-gnu", "examples:windows-gnu"}),
    "ci:macos": ("1d76db", "CI: also test and build the examples on macOS",
                 {"test:macos", "examples:macos"}),
    "ci:sanitizer": ("1d76db", "CI: also run the tests under AddressSanitizer", {"sanitizer"}),
    "ci:minimal": ("c5def5", "CI: only the checks that run no tests; fails until removed",
                   frozenset()),
}

# Paths no job in ci.yml builds or reads. fnmatch's `*` crosses `/`.
DOCS_PATHS = [
    "book/*",
    "*.md",
    "LICENSE-*",
    ".github/ISSUE_TEMPLATE/*",
    ".github/dependabot.yml",
    ".github/release.yml",
]
# A change to how CI runs exercises every job it could break.
CI_PATHS = [".github/workflows/ci.yml", ".github/ci/*"]

# Matched by DOCS_PATHS, but code all the same: src/lib.rs includes it as the
# crate's documentation, so its examples are doctests.
NOT_DOCS_PATHS = ["README.md"]


def is_docs_path(path):
    if any(fnmatch.fnmatchcase(path, p) for p in NOT_DOCS_PATHS):
        return False
    return any(fnmatch.fnmatchcase(path, p) for p in DOCS_PATHS)


class Facts:
    """Everything the decision depends on. None means "could not be found out"."""

    def __init__(self, event, changed_files=None, changed_files_error=None, labels=(),
                 base_ref="main", default_branch="main", same_repo=True,
                 children=(), children_error=None):
        self.event = event
        self.changed_files = changed_files
        self.changed_files_error = changed_files_error
        # A pull request's labels, or the labels a manual run's inputs stand for.
        self.labels = list(labels)
        self.base_ref = base_ref
        self.default_branch = default_branch
        # False when the head branch is in a fork.
        self.same_repo = same_repo
        # Open pull requests whose base is this one's head branch.
        self.children = None if children is None else list(children)
        self.children_error = children_error


class Plan:
    def __init__(self):
        self.selected = set()
        self.reasons = []
        self.warnings = []

    def select(self, units, reason):
        self.selected |= set(units)
        self.reasons.append(reason)

    def note(self, reason):
        self.reasons.append(reason)

    def warn(self, reason):
        self.warnings.append(reason)
        self.reasons.append("Warning: " + reason)


def decide(facts):
    plan = Plan()
    if facts.event == "workflow_dispatch":
        return decide_labels(plan, facts.labels, "the run's inputs", base=CORE)
    if facts.event != "pull_request":
        plan.select(ALL, "`{}` runs everything.".format(facts.event))
        return plan

    if facts.changed_files is None:
        plan.note("Changed files unknown ({}), so this is treated as a code change.".format(
            facts.changed_files_error or "no reason given"))
        base = CORE
    else:
        code = [f for f in facts.changed_files if not is_docs_path(f)]
        if facts.changed_files and not code:
            plan.note("Only documentation changed ({} changed files).".format(
                len(facts.changed_files)))
            base = DOCS
        elif not code:
            plan.note("No changed files listed, so this is treated as a code change.")
            base = CORE
        elif any(fnmatch.fnmatchcase(f, p) for f in code for p in CI_PATHS):
            plan.select(ALL, "The CI definition changed, so everything runs.")
            return plan
        else:
            plan.note("Code changed ({} of {} changed files, first `{}`).".format(
                len(code), len(facts.changed_files), code[0]))
            base = CORE
    return decide_labels(plan, facts.labels, "labels", base, stack_top(plan, facts))


def stack_top(plan, facts):
    """Whether this pull request tops a stack: based on another pull request's
    branch, with none based on its own. Its head holds the whole stack, so
    its run is the one that tests all of it."""
    if not facts.same_repo:
        plan.note("The head branch is in a fork, so this is not treated as part of a stack.")
        return False
    if facts.children is None:
        plan.note("Could not list pull requests based on this one ({}), so this is not "
                  "treated as the top of a stack.".format(facts.children_error or "no reason given"))
        return False
    children = ", ".join("#{}".format(n) for n in facts.children)
    if facts.base_ref == facts.default_branch:
        if children:
            plan.note("Bottom of a stack: {} based on this one.".format(children))
        return False
    if children:
        plan.note("Inside a stack: based on `{}`, with {} based on this one.".format(
            facts.base_ref, children))
        return False
    return True


def decide_labels(plan, labels, source, base, top_of_stack=False):
    """Applies ci: labels on top of `base`."""
    ci_labels = sorted(set(label for label in labels if label.startswith("ci:")))
    for label in ci_labels:
        if label not in LABELS:
            plan.warn("Unknown label `{}` ignored; the CI labels are {}.".format(
                label, ", ".join("`{}`".format(name) for name in LABELS)))
    if "ci:full" in ci_labels:
        plan.select(ALL, "`ci:full` from {}: everything runs.".format(source))
        return plan
    if top_of_stack and "ci:minimal" not in ci_labels:
        plan.select(ALL, "Top of a stack (based on another pull request's branch, with "
                    "nothing based on this one), so everything runs.")
        return plan
    if "ci:minimal" in ci_labels and base == CORE:
        plan.select(MINIMAL | {"minimal-notice"},
                    "`ci:minimal` from {}: only the checks that run no tests, plus a job "
                    "that fails until the label is removed.".format(source))
    else:
        plan.select(base, "The {} set runs.".format(
            "documentation" if base == DOCS else "default"))
    for label in ci_labels:
        if label in LABELS and label != "ci:minimal":
            plan.select(LABELS[label][2], "`{}` from {} adds {}.".format(
                label, source, ", ".join(sorted(LABELS[label][2]))))
    return plan


def outputs(plan):
    out = {}
    for job in JOBS:
        units = [u for u in UNITS if u["job"] == job and u["id"] in plan.selected]
        key = job.replace("-", "_")
        out["run_" + key] = "true" if units else "false"
        if job in MATRIX_JOBS:
            out[key + "_matrix"] = json.dumps(
                {"include": [leg for u in units for leg in legs(u)]}, separators=(",", ":"))
    return out


def legs(unit):
    shards = unit.get("shards")
    if not shards:
        return [unit["matrix"]]
    return [dict(unit["matrix"], shard=k, shards=shards) for k in range(1, shards + 1)]


def summary(plan):
    lines = ["## CI plan", ""]
    lines += ["- " + r for r in plan.reasons]
    lines += ["", "| Job | Runs |", "| --- | --- |"]
    for uid in UNIT_IDS:
        lines.append("| `{}` | {} |".format(uid, "yes" if uid in plan.selected else "skipped"))
    return "\n".join(lines) + "\n"


# --- Gathering facts on a runner -------------------------------------------

def gh_lines(args):
    """Runs `gh` and returns its stdout lines, or raises RuntimeError."""
    try:
        done = subprocess.run(["gh"] + args, capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as err:
        raise RuntimeError("gh could not be run: {}".format(err))
    if done.returncode != 0:
        raise RuntimeError("gh {} failed: {}".format(
            args[0], " ".join(done.stderr.split())[:300] or "exit status {}".format(done.returncode)))
    return [line for line in done.stdout.splitlines() if line]


def pr_changed_files(repo, pr):
    """Every path the pull request adds, changes or removes; a rename gives both
    names. The API stops listing at 3000 files, so a short list is an error."""
    rows = gh_lines([
        "api", "--paginate", "repos/{}/pulls/{}/files?per_page=100".format(repo, pr["number"]),
        "--jq", ".[] | [.filename, .previous_filename // \"\"] | @tsv"])
    expected = pr.get("changed_files")
    if not isinstance(expected, int):
        raise RuntimeError("the event does not say how many files changed")
    if len(rows) < expected:
        raise RuntimeError("the API listed {} of {} changed files".format(len(rows), expected))
    return sorted({name for row in rows for name in row.split("\t") if name})


def gather_facts(env):
    event = env["GITHUB_EVENT_NAME"]
    with open(env["GITHUB_EVENT_PATH"], encoding="utf-8") as f:
        payload = json.load(f)
    if event == "workflow_dispatch":
        # Each boolean input is named after the label it stands for. Values
        # arrive as booleans or as the strings "true" and "false".
        inputs = payload.get("inputs") or {}
        return Facts(event, labels=["ci:" + name for name, value in inputs.items()
                                    if value is True or value == "true"])
    if event != "pull_request":
        return Facts(event)
    repo = env["GITHUB_REPOSITORY"]
    pr = payload["pull_request"]
    head_repo = (pr["head"].get("repo") or {}).get("full_name")
    facts = Facts(event,
                  labels=[label["name"] for label in pr.get("labels", [])],
                  base_ref=pr["base"]["ref"],
                  default_branch=payload["repository"]["default_branch"],
                  same_repo=head_repo == repo)
    try:
        facts.changed_files = pr_changed_files(repo, pr)
    except RuntimeError as err:
        facts.changed_files_error = str(err)
    if facts.same_repo:
        try:
            facts.children = pr_children(repo, pr["head"]["ref"])
        except RuntimeError as err:
            facts.children, facts.children_error = None, str(err)
    return facts


def pr_children(repo, head_ref):
    """Open pull requests whose base is `head_ref`. Only meaningful for a head
    in `repo` itself: a base is always a branch of the base repository."""
    return [int(n) for n in gh_lines([
        "api", "--paginate",
        "repos/{}/pulls?state=open&per_page=100&base={}".format(
            repo, urllib.parse.quote(head_ref, safe="")),
        "--jq", ".[].number"])]


def write_outputs(out, path):
    with open(path, "a", encoding="utf-8") as f:
        for key, value in out.items():
            f.write("{}={}\n".format(key, value))


def run_on_runner():
    env = os.environ
    plan = decide(gather_facts(env))
    out = outputs(plan)
    text = summary(plan)
    print(text)
    for warning in plan.warnings:
        print("::warning title=CI plan::" + warning)
    for key, value in out.items():
        print("{}={}".format(key, value))
    write_outputs(out, env["GITHUB_OUTPUT"])
    if env.get("GITHUB_STEP_SUMMARY"):
        with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(text)


# --- Off-runner use ---------------------------------------------------------

def facts_from_args(args):
    changed = None if args.changed_unknown else list(args.changed)
    return Facts(args.event, changed_files=changed,
                 changed_files_error="--changed-unknown" if args.changed_unknown else None,
                 labels=args.label, base_ref=args.base, default_branch=args.default_branch,
                 same_repo=not args.fork,
                 children=None if args.children == "unknown" else
                 [int(n) for n in args.children.split(",") if n],
                 children_error="--children unknown" if args.children == "unknown" else None)


def pr(files=("engine/src/lib.rs",), labels=(), **stack):
    return Facts("pull_request", list(files), labels=labels, **stack)


DOCS_FILES = ["book/src/tutorial.md", "engine/README.md", "LICENSE-MIT"]
NOTICE = {"minimal-notice"}

CASES = [
    # (description, Facts, expected selection)
    ("push to main", Facts("push"), ALL),
    ("schedule", Facts("schedule"), ALL),
    ("manual run, every input off", Facts("workflow_dispatch"), CORE),
    ("manual run, full", Facts("workflow_dispatch", labels=["ci:full", "ci:macos"]), ALL),
    ("manual run, one group", Facts("workflow_dispatch", labels=["ci:libclang"]),
     CORE | LABELS["ci:libclang"][2]),
    ("manual run, minimal", Facts("workflow_dispatch", labels=["ci:minimal"]), MINIMAL | NOTICE),
    ("docs-only pull request", pr(DOCS_FILES), DOCS),
    ("book assets only", pr(["book/book.toml", "book/mermaid.min.js"]), DOCS),
    ("docs-only plus a group", pr(DOCS_FILES, ["ci:macos"]), DOCS | LABELS["ci:macos"][2]),
    ("docs-only plus ci:minimal", pr(DOCS_FILES, ["ci:minimal"]), DOCS),
    ("docs-only plus ci:full", pr(DOCS_FILES, ["ci:full"]), ALL),
    ("root README is the crate docs", pr(["README.md", "book/src/index.md"]), CORE),
    ("docs plus code", pr(["book/src/index.md", "engine/src/lib.rs"]), CORE),
    ("a rename out of code lists the old name",
     pr(["engine/src/notes.md", "engine/src/notes.rs"]), CORE),
    ("submodule bump", pr(["engine/third_party/rust-bindgen"]), CORE),
    ("CI definition change", pr([".github/workflows/ci.yml"]), ALL),
    ("plan change", pr([".github/ci/plan.py", "book/src/contributing.md"]), ALL),
    ("changed files unknown", Facts("pull_request", None, "API error"), CORE),
    ("no changed files", pr([]), CORE),
    ("plain pull request", pr(), CORE),
    ("ci:libclang", pr(labels=["ci:libclang"]), CORE | LABELS["ci:libclang"][2]),
    ("ci:libclang and ci:full", pr(labels=["ci:libclang", "ci:full"]), ALL),
    ("two groups", pr(labels=["ci:toolchains", "ci:windows-gnu"]),
     CORE | LABELS["ci:toolchains"][2] | LABELS["ci:windows-gnu"][2]),
    ("ci:minimal", pr(labels=["ci:minimal"]), MINIMAL | NOTICE),
    ("ci:minimal plus a group", pr(labels=["ci:minimal", "ci:sanitizer"]),
     MINIMAL | NOTICE | {"sanitizer"}),
    ("ci:minimal and ci:full", pr(labels=["ci:minimal", "ci:full"]), ALL),
    ("misspelt ci: label", pr(labels=["ci:libclng"]), CORE),
    ("labels CI ignores", pr(labels=["bug", "dependencies"]), CORE),
    ("every group", pr(labels=[name for name in LABELS if name not in ("ci:full", "ci:minimal")]),
     ALL),
    ("ordinary pull request", pr(base_ref="main", children=[]), CORE),
    ("bottom of a stack", pr(base_ref="main", children=[302]), CORE),
    ("middle of a stack", pr(base_ref="map-a", children=[303]), CORE),
    ("middle of a stack plus a group", pr(base_ref="map-a", children=[303], labels=["ci:macos"]),
     CORE | LABELS["ci:macos"][2]),
    ("top of a stack", pr(base_ref="map-b", children=[]), ALL),
    ("top of a stack, docs only", pr(DOCS_FILES, base_ref="map-b", children=[]), ALL),
    ("top of a stack with ci:minimal", pr(base_ref="map-b", children=[], labels=["ci:minimal"]),
     MINIMAL | NOTICE),
    ("stack lookup failed", pr(base_ref="map-b", children=None, children_error="HTTP 502"), CORE),
    ("fork based on another branch", pr(base_ref="map-b", same_repo=False), CORE),
    ("repository whose default branch is not main",
     pr(base_ref="trunk", default_branch="trunk", children=[]), CORE),
]


def check_sets():
    """Invariants of the sets themselves."""
    problems = []
    groups = set().union(*(units for _, _, units in LABELS.values()))
    if not CORE <= ALL or not MINIMAL <= CORE or not DOCS <= CORE:
        problems.append("expected DOCS and MINIMAL within CORE within ALL")
    if CORE | groups != ALL:
        problems.append("no label reaches {}".format(sorted(ALL - CORE - groups)))
    if not groups <= ALL:
        problems.append("labels name unknown units {}".format(sorted(groups - ALL)))
    for job in MATRIX_JOBS:
        entries = json.loads(outputs(decide(Facts("push")))[job.replace("-", "_") + "_matrix"])
        keys = [json.dumps(entry, sort_keys=True) for entry in entries["include"]]
        if len(keys) != len(set(keys)):
            problems.append("job `{}` has duplicate legs".format(job))
    if decide(pr(labels=["ci:libclng"])).warnings == []:
        problems.append("a misspelt ci: label gives no warning")
    return problems


def check_book(path):
    """The contributing page documents every label."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    return ["label `{}` is not documented in {}".format(name, os.path.basename(path))
            for name in LABELS if "`{}`".format(name) not in text]


def check_workflow(path):
    """ci.yml must map and consume exactly the outputs this script writes. It
    must also gate every job it describes on them: a misspelt output reads as
    empty, which would skip a job for good without anyone noticing."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    emitted = set(outputs(decide(Facts("push"))))
    problems = []
    mapped = dict(re.findall(r"^\s+(\w+): \$\{\{ *steps\.plan\.outputs\.(\w+) *\}\}\s*$",
                             text, re.M))
    for key, source in mapped.items():
        if key != source:
            problems.append("plan output `{}` maps steps.plan.outputs.{}".format(key, source))
    if set(mapped) != emitted:
        problems.append("plan job outputs {} but the script writes {}".format(
            sorted(set(mapped) - emitted), sorted(emitted - set(mapped))))
    consumed = set(re.findall(r"needs\.plan\.outputs\.(\w+)", text))
    for key in sorted(consumed - emitted):
        problems.append("ci.yml reads needs.plan.outputs.{}, which is never written".format(key))
    for key in sorted(emitted - consumed):
        problems.append("output `{}` is written but nothing reads it".format(key))
    blocks = re.split(r"^  (?=[a-z][\w-]*:\s*$)", text.split("\njobs:\n", 1)[1], flags=re.M)
    for block in blocks:
        job = block.split(":", 1)[0]
        if job not in JOBS:
            continue
        gate = "if: needs.plan.outputs.run_{} == 'true'".format(job.replace("-", "_"))
        if "needs: plan" not in block or gate not in block:
            problems.append("job `{}` lacks `needs: plan` or `{}`".format(job, gate))
    inputs = re.search(r"^  workflow_dispatch:\n    inputs:\n((?:      .*\n|\s*\n)+)", text, re.M)
    names = set(re.findall(r"^      ([\w-]+):", inputs.group(1), re.M)) if inputs else set()
    if names != {name[len("ci:"):] for name in LABELS}:
        problems.append("workflow_dispatch inputs {} do not match the labels {}".format(
            sorted(names), sorted(LABELS)))
    found = {b.split(":", 1)[0] for b in blocks}
    for job in JOBS:
        if job not in found:
            problems.append("job `{}` is planned but not in ci.yml".format(job))
    return problems


def self_test():
    failures = 0
    for description, facts, expected in CASES:
        got = decide(facts).selected
        status = "ok  " if got == set(expected) else "FAIL"
        if got != set(expected):
            failures += 1
        print("{} {}".format(status, description))
        if got != set(expected):
            print("     missing: {}".format(sorted(set(expected) - got)))
            print("     extra:   {}".format(sorted(got - set(expected))))
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
    checks = [
        ("the label sets are consistent", check_sets()),
        ("ci.yml consumes exactly the plan's outputs",
         check_workflow(os.path.join(root, ".github", "workflows", "ci.yml"))),
        ("the book documents every label",
         check_book(os.path.join(root, "book", "src", "contributing.md"))),
    ]
    for description, problems in checks:
        for problem in problems:
            print("FAIL {}: {}".format(description, problem))
        if not problems:
            print("ok   " + description)
        failures += 1 if problems else 0
    total = len(CASES) + len(checks)
    print("{} of {} checks failed".format(failures, total) if failures
          else "all {} checks passed".format(total))
    return 1 if failures else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command")
    sub.add_parser("self-test")
    what_if = sub.add_parser("what-if")
    what_if.add_argument("--event", default="pull_request")
    what_if.add_argument("--changed", action="append", default=[], metavar="PATH")
    what_if.add_argument("--changed-unknown", action="store_true")
    what_if.add_argument("--label", action="append", default=[], metavar="NAME",
                         help="a pull request label, or for a manual run ci:<input>")
    what_if.add_argument("--base", default="main", help="the pull request's base branch")
    what_if.add_argument("--default-branch", default="main")
    what_if.add_argument("--fork", action="store_true", help="the head branch is in a fork")
    what_if.add_argument("--children", default="", metavar="N,N|unknown",
                         help="open pull requests based on this one's head branch")
    args = parser.parse_args()
    if args.command == "self-test":
        return self_test()
    if args.command == "what-if":
        plan = decide(facts_from_args(args))
        sys.stdout.write(summary(plan))
        for key, value in outputs(plan).items():
            print("{}={}".format(key, value))
        return 0
    run_on_runner()
    return 0


if __name__ == "__main__":
    sys.exit(main())
