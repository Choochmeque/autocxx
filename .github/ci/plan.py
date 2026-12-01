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

# One unit per job, or per leg of a matrix job. A leg's "matrix" is that leg's
# entry in the job's `include`, unchanged; ci.yml's steps read these keys.
UNITS = [
    {"id": "test:nightly", "job": "test", "matrix": {"rust": "nightly"}},
    {"id": "test:beta", "job": "test", "matrix": {"rust": "beta"}},
    {"id": "test:stable", "job": "test", "matrix": {"rust": "stable"}},
    {"id": "test:macos", "job": "test",
     "matrix": {"name": "macOS", "rust": "nightly", "os": "macos"}},
    # Disabled upstream in 2022 for never-diagnosed failures
    # (google/autocxx#1134). Turned back on advisorily in 2026, which
    # revealed the cause of eight of its ten failures: nothing told
    # clang to parse headers for a GNU target, so it used Microsoft's
    # standard library and ABI while g++ compiled the generated C++
    # against libstdc++. With that fixed (engine/src/clang_target.rs)
    # the leg ran fully green and the job is blocking like its msvc
    # sibling.
    {"id": "test:windows-gnu", "job": "test",
     "matrix": {"name": "Windows (gnu)",
                "rust": "nightly-x86_64-pc-windows-gnu", "os": "windows"}},
    {"id": "test:windows-msvc", "job": "test",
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
]

UNIT_IDS = [u["id"] for u in UNITS]
JOBS = list(dict.fromkeys(u["job"] for u in UNITS))
MATRIX_JOBS = [j for j in JOBS if any("matrix" in u for u in UNITS if u["job"] == j)]

ALL = frozenset(UNIT_IDS)

# What a pull request touching nothing but documentation runs.
DOCS = frozenset({"fmt", "doc"})

# Paths no job in ci.yml builds or reads. fnmatch's `*` crosses `/`.
DOCS_PATHS = [
    "book/*",
    "*.md",
    "LICENSE-*",
    ".github/ISSUE_TEMPLATE/*",
    ".github/dependabot.yml",
    ".github/release.yml",
]
# Matched by DOCS_PATHS, but code all the same: src/lib.rs includes it as the
# crate's documentation, so its examples are doctests.
NOT_DOCS_PATHS = ["README.md"]


def is_docs_path(path):
    if any(fnmatch.fnmatchcase(path, p) for p in NOT_DOCS_PATHS):
        return False
    return any(fnmatch.fnmatchcase(path, p) for p in DOCS_PATHS)


class Facts:
    """Everything the decision depends on. None means "could not be found out"."""

    def __init__(self, event, changed_files=None, changed_files_error=None):
        self.event = event
        self.changed_files = changed_files
        self.changed_files_error = changed_files_error


class Plan:
    def __init__(self):
        self.selected = set()
        self.reasons = []

    def select(self, units, reason):
        self.selected |= set(units)
        self.reasons.append(reason)

    def note(self, reason):
        self.reasons.append(reason)


def decide(facts):
    plan = Plan()
    if facts.event != "pull_request":
        plan.select(ALL, "`{}` runs everything.".format(facts.event))
        return plan

    if facts.changed_files is None:
        plan.select(ALL, "Changed files unknown ({}), so everything runs.".format(
            facts.changed_files_error or "no reason given"))
        return plan
    code = [f for f in facts.changed_files if not is_docs_path(f)]
    if facts.changed_files and not code:
        plan.select(DOCS, "Only documentation changed ({} changed files), so only the "
                    "documentation checks run.".format(len(facts.changed_files)))
        return plan
    if not code:
        plan.select(ALL, "No changed files listed, so everything runs.")
        return plan
    plan.select(ALL, "Code changed ({} of {} files, first `{}`), so everything runs.".format(
        len(code), len(facts.changed_files), code[0]))
    return plan


def outputs(plan):
    out = {}
    for job in JOBS:
        units = [u for u in UNITS if u["job"] == job and u["id"] in plan.selected]
        key = job.replace("-", "_")
        out["run_" + key] = "true" if units else "false"
        if job in MATRIX_JOBS:
            out[key + "_matrix"] = json.dumps(
                {"include": [u["matrix"] for u in units]}, separators=(",", ":"))
    return out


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
    if event != "pull_request":
        return Facts(event)
    with open(env["GITHUB_EVENT_PATH"], encoding="utf-8") as f:
        payload = json.load(f)
    pr = payload["pull_request"]
    try:
        changed = pr_changed_files(env["GITHUB_REPOSITORY"], pr)
        return Facts(event, changed_files=changed)
    except RuntimeError as err:
        return Facts(event, changed_files_error=str(err))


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
                 changed_files_error="--changed-unknown" if args.changed_unknown else None)


CASES = [
    # (description, Facts, expected selection)
    ("push to main", Facts("push"), ALL),
    ("schedule", Facts("schedule"), ALL),
    ("manual dispatch", Facts("workflow_dispatch"), ALL),
    ("docs-only pull request",
     Facts("pull_request", ["book/src/tutorial.md", "engine/README.md", "LICENSE-MIT"]), DOCS),
    ("book assets only", Facts("pull_request", ["book/book.toml", "book/mermaid.min.js"]), DOCS),
    ("root README is the crate docs",
     Facts("pull_request", ["README.md", "book/src/index.md"]), ALL),
    ("docs plus code", Facts("pull_request", ["book/src/index.md", "engine/src/lib.rs"]), ALL),
    ("a rename out of code lists the old name",
     Facts("pull_request", ["engine/src/notes.md", "engine/src/notes.rs"]), ALL),
    ("workflow change", Facts("pull_request", [".github/workflows/ci.yml"]), ALL),
    ("plan change", Facts("pull_request", [".github/ci/plan.py"]), ALL),
    ("submodule bump", Facts("pull_request", ["engine/third_party/rust-bindgen"]), ALL),
    ("changed files unknown", Facts("pull_request", None, "API error"), ALL),
    ("no changed files", Facts("pull_request", []), ALL),
]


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
    workflow = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "workflows", "ci.yml")
    problems = check_workflow(workflow)
    for problem in problems:
        print("FAIL ci.yml: " + problem)
    if not problems:
        print("ok   ci.yml consumes exactly the plan's outputs")
    failures += len(problems)
    print("{} of {} checks failed".format(failures, len(CASES) + 1) if failures
          else "all {} cases passed".format(len(CASES)))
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
