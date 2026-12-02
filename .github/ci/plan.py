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

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")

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
    # The slowest job by far.
    {"id": "sanitizer", "job": "sanitizer", "shards": 4, "matrix": {}},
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


# Pull request activity that leaves the head commit as it was, so whatever
# already passed on it need not run again.
CARRY_ACTIONS = ("labeled", "unlabeled", "ready_for_review", "converted_to_draft")


class Facts:
    """Everything the decision depends on. None means "could not be found out"."""

    def __init__(self, event, changed_files=None, changed_files_error=None, labels=(),
                 base_ref="main", default_branch="main", same_repo=True,
                 children=(), children_error=None, action=None,
                 passed=None, passed_error=None, draft=False):
        self.event = event
        self.draft = draft
        # The pull_request event's activity type.
        self.action = action
        # Units that passed on this head commit in earlier runs, as
        # passed_units() finds them; only gathered for CARRY_ACTIONS.
        self.passed = None if passed is None else set(passed)
        self.passed_error = passed_error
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
        # Selected, but already passed on this commit, so not started.
        self.carried = set()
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
            return carry_over(plan, facts)
        else:
            plan.note("Code changed ({} of {} changed files, first `{}`).".format(
                len(code), len(facts.changed_files), code[0]))
            base = CORE
    everything = runs_everything(plan, facts, docs_only=base == DOCS)
    return carry_over(decide_labels(plan, facts.labels, "labels", base, everything), facts)


def carry_over(plan, facts):
    """Drops what already passed on this commit when the run's trigger left
    the commit alone. A job whose outcome depends on the labels is always
    decided afresh."""
    if facts.action not in CARRY_ACTIONS:
        return plan
    if facts.passed is None:
        plan.note("Could not read the results of earlier runs on this commit ({}), so the "
                  "whole selected set runs.".format(facts.passed_error or "no reason given"))
        return plan
    notices = {u["id"] for u in UNITS if u.get("notice")}
    carried = (plan.selected & facts.passed) - notices
    if not carried:
        plan.note("Nothing selected has passed on this commit yet, so the whole selected "
                  "set runs.")
        return plan
    plan.selected -= carried
    plan.carried = carried
    plan.note("`{}` left the commit unchanged, so what already passed on it in an earlier "
              "run is not run again: {}.".format(facts.action, ", ".join(
                  "`{}`".format(uid) for uid in UNIT_IDS if uid in carried)))
    return plan


def runs_everything(plan, facts, docs_only):
    """Whether this pull request runs everything: ready for review with no
    pull request based on it. Its head then holds all the work stacked so
    far. Documentation alone runs the documentation set, unless it tops a
    stack, whose branch also holds the code of the pull requests below."""
    if facts.draft:
        plan.note("A draft, so it does not run everything.")
        return False
    # Nothing can be based on a fork's branch.
    if facts.same_repo:
        if facts.children is None:
            plan.note("Could not list pull requests based on this one ({}), so it does not "
                      "run everything.".format(facts.children_error or "no reason given"))
            return False
        if facts.children:
            plan.note("{} based on this one, so it does not run everything.".format(
                ", ".join("#{}".format(n) for n in facts.children)))
            return False
    if facts.base_ref != facts.default_branch:
        plan.note("Top of a stack: based on `{}`, with nothing based on this one.".format(
            facts.base_ref))
        return True
    return not docs_only


def decide_labels(plan, labels, source, base, everything=False):
    """Applies ci: labels on top of `base`."""
    ci_labels = sorted(set(label for label in labels if label.startswith("ci:")))
    for label in ci_labels:
        if label not in LABELS:
            plan.warn("Unknown label `{}` ignored; the CI labels are {}.".format(
                label, ", ".join("`{}`".format(name) for name in LABELS)))
    if "ci:full" in ci_labels:
        plan.select(ALL, "`ci:full` from {}: everything runs.".format(source))
        return plan
    if everything and "ci:minimal" not in ci_labels:
        plan.select(ALL, "Ready for review with no pull request based on it, so everything "
                    "runs.")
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
        lines.append("| `{}` | {} |".format(
            uid, "yes" if uid in plan.selected else
            "passed in an earlier run" if uid in plan.carried else "skipped"))
    return "\n".join(lines) + "\n"


# --- Job names --------------------------------------------------------------

def job_blocks(text):
    """ci.yml's jobs, each as the text of its block, by job id."""
    blocks = re.split(r"^  (?=[a-z][\w-]*:\s*$)", text.split("\njobs:\n", 1)[1], flags=re.M)
    return {block.split(":", 1)[0]: block for block in blocks}


def name_templates(text):
    """Each job's `name:` as ci.yml writes it."""
    templates = {}
    for job, block in job_blocks(text).items():
        found = re.search(r"^    name: (.+?)\s*$", block, re.M)
        if found:
            templates[job] = found.group(1)
    return templates


def read_name_templates():
    with open(os.path.join(ROOT, ".github", "workflows", "ci.yml"), encoding="utf-8") as f:
        return name_templates(f.read())


EXPRESSION = re.compile(r"\$\{\{(.*?)\}\}")
TOKEN = re.compile(r"\s*(?:(\|\||&&|[(),])|'((?:[^']|'')*)'|(\d+)|([A-Za-z_][\w.-]*))")


def render_name(template, matrix):
    """A job's name as GitHub shows it, which is also its check run's name.
    Knows only the expression syntax ci.yml's names use; anything else is a
    ValueError, which the self-test reports."""
    return EXPRESSION.sub(lambda m: as_string(evaluate(m.group(1), matrix)), template)


def as_string(value):
    if value is None:
        return ""
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def truthy(value):
    return not (value is None or value is False or value == "" or
                (not isinstance(value, bool) and value == 0))


def evaluate(expr, matrix):
    tokens, pos, expr = [], 0, expr.strip()
    while pos < len(expr):
        found = TOKEN.match(expr, pos)
        if not found or found.end() == pos:
            raise ValueError("cannot parse `{}`".format(expr))
        op, string, number, name = found.groups()
        if op:
            tokens.append(("op", op))
        elif string is not None:
            tokens.append(("value", string.replace("''", "'")))
        elif number:
            tokens.append(("value", int(number)))
        else:
            tokens.append(("name", name))
        pos = found.end()

    def expect(i, op):
        if i >= len(tokens) or tokens[i] != ("op", op):
            raise ValueError("expected `{}` in `{}`".format(op, expr))
        return i + 1

    def primary(i):
        if i >= len(tokens):
            raise ValueError("`{}` ends early".format(expr))
        kind, value = tokens[i]
        if kind == "value":
            return value, i + 1
        if tokens[i] == ("op", "("):
            value, i = either(i + 1)
            return value, expect(i, ")")
        if tokens[i] == ("name", "format"):
            i = expect(i + 1, "(")
            args = []
            while True:
                arg, i = either(i)
                args.append(arg)
                if i < len(tokens) and tokens[i] == ("op", ","):
                    i += 1
                    continue
                return format_string(args), expect(i, ")")
        if kind == "name" and value.startswith("matrix."):
            return matrix.get(value[len("matrix."):]), i + 1
        raise ValueError("unsupported `{}` in `{}`".format(value, expr))

    def both(i):
        value, i = primary(i)
        while i < len(tokens) and tokens[i] == ("op", "&&"):
            right, i = primary(i + 1)
            value = right if truthy(value) else value
        return value, i

    def either(i):
        value, i = both(i)
        while i < len(tokens) and tokens[i] == ("op", "||"):
            right, i = both(i + 1)
            value = value if truthy(value) else right
        return value, i

    value, end = either(0)
    if end != len(tokens):
        raise ValueError("trailing tokens in `{}`".format(expr))
    return value


def format_string(args):
    def replace(m):
        if m.group(0) in ("{{", "}}"):
            return m.group(0)[0]
        return as_string(args[1 + int(m.group(1))])
    return re.sub(r"\{\{|\}\}|\{(\d+)\}", replace, as_string(args[0]))


def unit_names(unit, templates):
    """The names of the jobs a unit starts."""
    template = templates.get(unit["job"], unit["job"])
    return [render_name(template, leg) for leg in (legs(unit) if "matrix" in unit else [{}])]


def passed_units(jobs, templates):
    """Units every job of which passed, judged by its latest result. `jobs`
    are (order, name, status, conclusion) from earlier runs on the same
    commit. A skipped job says nothing about the code, so it is passed over;
    anything else, a job still running included, replaces what came before."""
    latest = {}
    for _, name, status, conclusion in sorted(jobs):
        if conclusion == "skipped":
            continue
        latest[name] = conclusion if status == "completed" else status
    return {u["id"] for u in UNITS
            if all(latest.get(name) == "success" for name in unit_names(u, templates))}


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
                  draft=bool(pr.get("draft")),
                  labels=[label["name"] for label in pr.get("labels", [])],
                  base_ref=pr["base"]["ref"],
                  default_branch=payload["repository"]["default_branch"],
                  same_repo=head_repo == repo,
                  action=payload.get("action"))
    try:
        facts.changed_files = pr_changed_files(repo, pr)
    except RuntimeError as err:
        facts.changed_files_error = str(err)
    if facts.same_repo:
        try:
            facts.children = pr_children(repo, pr["head"]["ref"])
        except RuntimeError as err:
            facts.children, facts.children_error = None, str(err)
    if facts.action in CARRY_ACTIONS:
        try:
            jobs = earlier_jobs(repo, workflow_file(env), pr, int(env["GITHUB_RUN_ID"]),
                                int(env.get("GITHUB_RUN_ATTEMPT") or 1))
            facts.passed = passed_units(jobs, read_name_templates())
        except (RuntimeError, ValueError, OSError) as err:
            facts.passed, facts.passed_error = None, str(err)
    return facts


def workflow_file(env):
    """This workflow's file name, from GITHUB_WORKFLOW_REF
    (`owner/repo/.github/workflows/ci.yml@refs/...`)."""
    return os.path.basename(env["GITHUB_WORKFLOW_REF"].split("@", 1)[0])


def pr_runs(repo, workflow, pr):
    """This workflow's pull_request runs on the pull request's head commit that
    are its own, newest first, as (id, status, conclusion)."""
    rows = gh_lines([
        "api", "--paginate",
        "repos/{}/actions/workflows/{}/runs?event=pull_request&per_page=100&head_sha={}".format(
            repo, urllib.parse.quote(workflow, safe=""), pr["head"]["sha"]),
        "--jq", ".workflow_runs[] | [.id, .status, (.conclusion // \"\"), "
                "([.pull_requests[]?.number | tostring] | join(\",\")), "
                "(.head_branch // \"\"), (.head_repository.full_name // \"\")] | @tsv"])
    runs = []
    for row in rows:
        run_id, status, conclusion, numbers, branch, head_repo = (row.split("\t") + [""] * 6)[:6]
        if run_of(pr, [n for n in numbers.split(",") if n], branch, head_repo):
            runs.append((int(run_id), status, conclusion))
    return sorted(runs, reverse=True)


def run_of(pr, numbers, branch, head_repo):
    """Whether a run on this pull request's head commit came from its own
    head branch. Another pull request from another branch or fork can share
    the commit but not the merge it tests. The pull requests the API lists
    for a run need not be the ones that started it, so they only rule out."""
    own_repo = (pr["head"].get("repo") or {}).get("full_name")
    if not own_repo or branch != pr["head"]["ref"] or head_repo != own_repo:
        return False
    return not numbers or str(pr["number"]) in [str(n) for n in numbers]


def run_jobs(repo, run_id, attempts):
    """A run's jobs as (order, name, status, conclusion, attempt); `attempts`
    is "latest" or "all"."""
    rows = gh_lines([
        "api", "--paginate",
        "repos/{}/actions/runs/{}/jobs?filter={}&per_page=100".format(repo, run_id, attempts),
        "--jq", ".jobs[] | [.created_at, .id, .name, .status, (.conclusion // \"\"), "
                "(.run_attempt // 1)] | @tsv"])
    jobs = []
    for row in rows:
        created, job_id, name, status, conclusion, attempt = (row.split("\t") + [""] * 6)[:6]
        jobs.append(((created, int(job_id)), name, status, conclusion, int(attempt or 1)))
    return jobs


def earlier_jobs(repo, workflow, pr, this_run, this_attempt):
    """Every attempt's jobs of this workflow's runs for this pull request on
    its head commit, up to the attempt now running."""
    jobs = []
    for run_id, _, _ in pr_runs(repo, workflow, pr):
        jobs += before_attempt(run_jobs(repo, run_id, "all"), run_id == this_run, this_attempt)
    return jobs


def before_attempt(jobs, own_run, this_attempt):
    """Drops the attempt now running, whose jobs are what is being planned.
    A re-run keeps its run's id, so its earlier attempts' failures count."""
    return [job[:4] for job in jobs if not own_run or job[4] < this_attempt]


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
                 children_error="--children unknown" if args.children == "unknown" else None,
                 action=args.action, draft=args.draft,
                 passed=None if args.passed == "unknown" else unit_list(args.passed),
                 passed_error="--passed unknown" if args.passed == "unknown" else None)


def unit_list(text):
    """Comma-separated unit ids; `@core`, `@minimal`, `@docs` and `@all` stand
    for those sets."""
    named = {"@core": CORE, "@minimal": MINIMAL, "@docs": DOCS, "@all": ALL}
    units = set()
    for item in (i.strip() for i in text.split(",")):
        if item in named:
            units |= named[item]
        elif item in UNIT_IDS:
            units.add(item)
        elif item:
            raise SystemExit("unknown unit `{}`; the units are {}".format(
                item, ", ".join(UNIT_IDS)))
    return units


def pr(files=("engine/src/lib.rs",), labels=(), draft=True, **stack):
    """A pull request; a draft unless said otherwise, so that it runs the
    default set."""
    return Facts("pull_request", list(files), labels=labels, draft=draft, **stack)


def ready(files=("engine/src/lib.rs",), labels=(), **stack):
    return pr(files, labels, draft=False, **stack)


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
    ("changed files unknown", Facts("pull_request", None, "API error", draft=True), CORE),
    ("changed files unknown, ready", Facts("pull_request", None, "API error"), ALL),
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
    ("draft standalone", pr(base_ref="main", children=[]), CORE),
    ("ready standalone", ready(base_ref="main", children=[]), ALL),
    ("ready standalone plus a group", ready(children=[], labels=["ci:macos"]), ALL),
    ("draft bottom of a stack", pr(base_ref="main", children=[302]), CORE),
    ("ready bottom of a stack", ready(base_ref="main", children=[302]), CORE),
    ("ready lower in a stack", ready(base_ref="map-a", children=[303]), CORE),
    ("ready lower plus a group", ready(base_ref="map-a", children=[303], labels=["ci:macos"]),
     CORE | LABELS["ci:macos"][2]),
    ("ready lower with a draft based on it", ready(base_ref="map-a", children=[304]), CORE),
    ("draft top", pr(base_ref="map-b", children=[]), CORE),
    ("ready top", ready(base_ref="map-b", children=[]), ALL),
    ("docs-only ready", ready(DOCS_FILES, base_ref="main", children=[]), DOCS),
    ("docs-only ready plus a group", ready(DOCS_FILES, ["ci:macos"], children=[]),
     DOCS | LABELS["ci:macos"][2]),
    ("docs-only ready top: its branch holds the code below",
     ready(DOCS_FILES, base_ref="map-b", children=[]), ALL),
    ("docs-only draft top", pr(DOCS_FILES, base_ref="map-b", children=[]), DOCS),
    ("ready with ci:minimal", ready(children=[], labels=["ci:minimal"]), MINIMAL | NOTICE),
    ("ready top with ci:minimal", ready(base_ref="map-b", children=[], labels=["ci:minimal"]),
     MINIMAL | NOTICE),
    ("ready, stack lookup failed",
     ready(base_ref="map-b", children=None, children_error="HTTP 502"), CORE),
    ("ready from a fork", ready(same_repo=False), ALL),
    ("draft from a fork", pr(base_ref="map-b", same_repo=False), CORE),
    ("docs-only ready in a repository whose default branch is not main",
     ready(DOCS_FILES, base_ref="trunk", default_branch="trunk", children=[]), DOCS),
    ("marked ready after a green default run",
     ready(children=[], action="ready_for_review", passed=CORE), ALL - CORE),
    ("marked ready while the draft's run was cancelled with nothing passed",
     ready(children=[], action="ready_for_review", passed=set()), ALL),
    ("marked ready with a pull request based on it",
     ready(children=[303], action="ready_for_review", passed=CORE), set()),
    ("marked ready, earlier results unreadable",
     ready(children=[], action="ready_for_review", passed=None, passed_error="HTTP 403"), ALL),
    ("converted to draft after its default set passed",
     pr(children=[], action="converted_to_draft", passed=CORE | {"sanitizer"}), set()),
    ("converted to draft while its full run was going",
     pr(children=[], action="converted_to_draft", passed={"clippy", "fmt"}),
     CORE - {"clippy", "fmt"}),
    ("label added after a green default run",
     pr(labels=["ci:macos"], action="labeled", passed=CORE), LABELS["ci:macos"][2]),
    ("label added after a partly green run",
     pr(labels=["ci:sanitizer"], action="labeled", passed={"clippy", "fmt", "test:beta"}),
     (CORE - {"clippy", "fmt"}) | {"sanitizer"}),
    ("label added while the first run was cancelled with nothing passed",
     pr(labels=["ci:macos"], action="labeled", passed=set()), CORE | LABELS["ci:macos"][2]),
    ("label added, earlier results unreadable",
     pr(labels=["ci:macos"], action="labeled", passed=None, passed_error="HTTP 403"),
     CORE | LABELS["ci:macos"][2]),
    ("label removed, the rest already passed",
     pr(action="unlabeled", passed=CORE | LABELS["ci:macos"][2]), set()),
    ("ci:minimal added after a green default run",
     pr(labels=["ci:minimal"], action="labeled", passed=CORE), NOTICE),
    ("ci:minimal added again after its notice failed",
     pr(labels=["ci:minimal"], action="labeled", passed=MINIMAL | NOTICE), NOTICE),
    ("ci:minimal removed after a reduced run",
     pr(action="unlabeled", passed=MINIMAL), CORE - MINIMAL),
    ("ci:full added on a ready pull request that already ran everything",
     ready(labels=["ci:full"], action="labeled", children=[], passed=ALL), set()),
    ("label added on a CI change",
     pr([".github/ci/plan.py"], ["ci:macos"], action="labeled", passed=CORE), ALL - CORE),
    ("a push never carries anything over",
     pr(action="synchronize", passed=CORE), CORE),
]

# The test job's name as ci.yml spelt it when these names were read off a run.
TEST_NAME = ("Test ${{matrix.name || format('Rust {0}', matrix.rust)}}${{matrix.shards && "
             "format(' ({0}/{1})', matrix.shard, matrix.shards) || ''}}")

NAME_CASES = [
    # (template, matrix, the name GitHub gave that job)
    (TEST_NAME, {"rust": "stable"}, "Test Rust stable"),
    (TEST_NAME, {"name": "Windows (msvc)", "rust": "nightly-x86_64-pc-windows-msvc",
                 "os": "windows", "flags": "/EHsc", "shard": 2, "shards": 3},
     "Test Windows (msvc) (2/3)"),
    ("Test libclang ${{matrix.libclang}}", {"libclang": 19}, "Test libclang 19"),
    ("Address Sanitizer (${{matrix.shard}}/${{matrix.shards}})", {"shard": 4, "shards": 4},
     "Address Sanitizer (4/4)"),
    ("MSRV", {}, "MSRV"),
]


def job(order, name, conclusion, status="completed"):
    return (("2026-12-02T00:00:00Z", order), name, status, conclusion)


MSVC = ["Test Windows (msvc) ({}/3)".format(k) for k in (1, 2, 3)]

PASSED_CASES = [
    # (description, jobs from earlier runs, units expected among the passed)
    ("every shard passed", [job(i, n, "success") for i, n in enumerate(MSVC)],
     {"test:windows-msvc"}),
    ("a shard never ran", [job(i, n, "success") for i, n in enumerate(MSVC[:2])], set()),
    ("a shard passed only in another run",
     [job(1, MSVC[0], "success"), job(2, MSVC[1], "success"), job(9, MSVC[2], "success")],
     {"test:windows-msvc"}),
    ("passed, then failed", [job(1, "Clippy", "success"), job(2, "Clippy", "failure")], set()),
    ("failed, then passed", [job(1, "Clippy", "failure"), job(2, "Clippy", "success")],
     {"clippy"}),
    ("passed, then skipped", [job(1, "Clippy", "success"), job(2, "Clippy", "skipped")],
     {"clippy"}),
    ("passed, then cancelled", [job(1, "Clippy", "success"), job(2, "Clippy", "cancelled")],
     set()),
    ("passed, then running again",
     [job(1, "Clippy", "success"), job(2, "Clippy", "", "in_progress")], set()),
    ("the ci:minimal notice never counts", [job(1, "Reduced by ci:minimal", "failure")], set()),
]


OWN_PR = {"number": 343, "head": {"ref": "map-b", "repo": {"full_name": "o/autocxx"}}}

ATTEMPT_CASES = [
    # (description, whether the jobs are this run's, attempts kept while
    # attempt 2 is planned)
    ("another run keeps every attempt", False, [1, 2]),
    ("this run keeps only the attempts before this one", True, [1]),
]

RUN_OF_CASES = [
    # (description, run_of() arguments after the pull request, expected)
    ("its own run", ([343], "map-b", "o/autocxx"), True),
    ("its own run, listed with another pull request", ([343, 350], "map-b", "o/autocxx"), True),
    ("its own branch, no pull request listed", ([], "map-b", "o/autocxx"), True),
    ("another pull request's run on the same commit", ([350], "map-c", "o/autocxx"), False),
    ("another branch, no pull request listed", ([], "map-c", "o/autocxx"), False),
    ("a fork's run on the same commit", ([], "map-b", "someone/autocxx"), False),
    ("its branch but listed only for another pull request", ([350], "map-b", "o/autocxx"),
     False),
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
    blocks = job_blocks(text)
    for job, block in blocks.items():
        if job not in JOBS:
            continue
        gate = "if: needs.plan.outputs.run_{} == 'true'".format(job.replace("-", "_"))
        if "needs: plan" not in block or gate not in block:
            problems.append("job `{}` lacks `needs: plan` or `{}`".format(job, gate))
    # A job passed in an earlier run is skipped, which would skip whatever
    # needed it.
    for needs in re.findall(r"^\s+needs:\s*(.*?)\s*$", text, re.M):
        if needs != "plan":
            problems.append("`needs: {}`: only the plan job may be needed".format(needs))
    inputs = re.search(r"^  workflow_dispatch:\n    inputs:\n((?:      .*\n|\s*\n)+)", text, re.M)
    names = set(re.findall(r"^      ([\w-]+):", inputs.group(1), re.M)) if inputs else set()
    if names != {name[len("ci:"):] for name in LABELS}:
        problems.append("workflow_dispatch inputs {} do not match the labels {}".format(
            sorted(names), sorted(LABELS)))
    for job in JOBS:
        if job not in blocks:
            problems.append("job `{}` is planned but not in ci.yml".format(job))
    return problems


def check_names(text):
    """Every unit's jobs have names, which tell the units apart."""
    templates = name_templates(text)
    problems, owner = [], {}
    for unit in UNITS:
        if unit["job"] not in templates:
            problems.append("job `{}` has no name".format(unit["job"]))
            continue
        try:
            names = unit_names(unit, templates)
        except (ValueError, IndexError) as err:
            problems.append("job `{}`: {}".format(unit["job"], err))
            continue
        for name in names:
            if name in owner:
                problems.append("`{}` and `{}` both start a job named `{}`".format(
                    owner[name], unit["id"], name))
            owner[name] = unit["id"]
    return problems


def compare(got, expected):
    return [] if got == expected else ["got {!r}, expected {!r}".format(got, expected)]


def self_test():
    rows = []
    for description, facts, expected in CASES:
        got = decide(facts).selected
        problems = [] if got == set(expected) else [
            "missing {}; extra {}".format(sorted(set(expected) - got), sorted(got - set(expected)))]
        rows.append((description, problems))
    for template, matrix, expected in NAME_CASES:
        rows.append(("job name `{}`".format(expected),
                     compare(render_name(template, matrix), expected)))
    workflow = os.path.join(ROOT, ".github", "workflows", "ci.yml")
    with open(workflow, encoding="utf-8") as f:
        text = f.read()
    for description, args, expected in RUN_OF_CASES:
        rows.append(("own run: " + description, compare(run_of(OWN_PR, *args), expected)))
    for description, own_run, expected in ATTEMPT_CASES:
        kept = before_attempt([job(k, "Clippy", "failure") + (k,) for k in (1, 2)], own_run, 2)
        rows.append(("attempts: " + description, compare([j[0][1] for j in kept], expected)))
    for description, jobs, expected in PASSED_CASES:
        rows.append(("passed: " + description, compare(
            sorted(passed_units(jobs, name_templates(text))), sorted(expected))))
    rows += [
        ("the label sets are consistent", check_sets()),
        ("ci.yml consumes exactly the plan's outputs", check_workflow(workflow)),
        ("job names map back to units", check_names(text)),
        ("the book documents every label",
         check_book(os.path.join(ROOT, "book", "src", "contributing.md"))),
    ]
    failures = 0
    for description, problems in rows:
        for problem in problems:
            print("FAIL {}: {}".format(description, problem))
        if not problems:
            print("ok   " + description)
        failures += 1 if problems else 0
    print("{} of {} checks failed".format(failures, len(rows)) if failures
          else "all {} checks passed".format(len(rows)))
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
    what_if.add_argument("--draft", action="store_true", help="the pull request is a draft")
    what_if.add_argument("--action", help="the pull_request activity type, e.g. labeled")
    what_if.add_argument("--passed", default="", metavar="UNIT,UNIT|unknown",
                         help="units already passed on the head commit (@core, @all, ...)")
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
