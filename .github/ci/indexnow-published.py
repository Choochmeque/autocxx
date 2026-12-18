#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Tells the search engines behind IndexNow which pages of the book GitHub
Pages has published since the last submission:

    indexnow-published.py [--dry-run] BOOK_TOML RECORD

Run from a checkout whose origin is the repository, by
.github/workflows/indexnow.yml.

The site as published is the newest Pages build that is built. The site as
submitted last is the gh-pages commit in the newest RECORD_NAME artifact of a
run on main: once the pages are submitted, the published commit is written to
RECORD for the workflow to upload as that artifact. Thus a run that fails or
is cancelled leaves its pages to the next one, and several deployments to
gh-pages between two Pages builds count as one. Both commits are fetched from
origin and compared by indexnow.py. With no such artifact every page is
submitted.

A Pages build that errored, the one that triggered the run or the newest,
fails the run, and so does a run on a GITHUB_REF other than main, whose
record would not count. --dry-run stops after listing the pages and writes no
RECORD.

The repository is GITHUB_REPOSITORY on GITHUB_API_URL, read with the token in
GH_TOKEN; the triggering event is in GITHUB_EVENT_PATH, if set.
"""

import importlib.util
import io
import itertools
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
import zipfile
from datetime import datetime
from pathlib import Path

spec = importlib.util.spec_from_file_location("indexnow", Path(__file__).with_name("indexnow.py"))
indexnow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(indexnow)
Fail = indexnow.Fail

RECORD_NAME = "indexnow-submitted"


class Redirect(urllib.request.HTTPRedirectHandler):
    """Leaves a redirect to the caller, which follows it without the token."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def environment(name):
    value = os.environ.get(name)
    if not value:
        raise Fail(f"{name} is not set")
    return value


def get(url, headers):
    """The body a GET of the URL is answered with, following redirects
    without the headers."""
    request = urllib.request.Request(url, headers={"User-Agent": indexnow.USER_AGENT, **headers})
    try:
        with urllib.request.build_opener(Redirect).open(request, timeout=indexnow.REQUEST_TIMEOUT) as response:
            return response.read()
    except urllib.error.HTTPError as e:
        location = e.headers.get("Location")
        if e.code in (301, 302, 303, 307, 308) and location:
            return get(location, {})
        raise Fail(f"{url} answered {e.code}: {e.read().decode(errors='replace').strip()}") from None
    except OSError as e:
        raise Fail(f"{url}: {e}") from None


def github(url):
    """What the GitHub API answers a GET of the URL with."""
    return get(
        url,
        {
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {environment('GH_TOKEN')}",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )


def api(path):
    return json.loads(github(os.environ.get("GITHUB_API_URL", "https://api.github.com") + path))


def when(timestamp):
    return datetime.fromisoformat(timestamp)


def check(build):
    if build.get("status") == "errored":
        error = (build.get("error") or {}).get("message")
        raise Fail(f"GitHub Pages could not build {build.get('commit')}: {error}")


def newest_built(builds):
    """The commit of the newest build that is built."""
    builds = sorted(builds, key=lambda build: when(build["created_at"]))
    if builds:
        check(builds[-1])
    built = [build for build in builds if build["status"] == "built"]
    if not built:
        raise Fail("GitHub Pages has built nothing yet")
    return built[-1]["commit"]


def submitted(repository):
    """The commit in the newest record of a run on main, if any."""
    records = []
    for page in itertools.count(1):
        artifacts = api(f"/repos/{repository}/actions/artifacts?name={RECORD_NAME}&per_page=100&page={page}")
        records += [
            artifact
            for artifact in artifacts["artifacts"]
            if not artifact["expired"] and (artifact.get("workflow_run") or {}).get("head_branch") == "main"
        ]
        if len(artifacts["artifacts"]) < 100:
            break
    if not records:
        return None
    record = max(records, key=lambda artifact: when(artifact["created_at"]))
    try:
        with zipfile.ZipFile(io.BytesIO(github(record["archive_download_url"]))) as archive:
            names = archive.namelist()
            if len(names) != 1:
                raise Fail(f"{RECORD_NAME} artifact {record['id']} holds {names}, not one commit")
            commit = archive.read(names[0]).decode(errors="replace").strip()
    except zipfile.BadZipFile as e:
        raise Fail(f"{RECORD_NAME} artifact {record['id']}: {e}") from None
    if len(commit) != 40 or not all(c in "0123456789abcdef" for c in commit):
        raise Fail(f"{RECORD_NAME} artifact {record['id']} holds {commit!r}, not a commit")
    return commit


def git(*args):
    result = subprocess.run(["git", *args], capture_output=True, check=False)
    if result.returncode != 0:
        raise Fail(f"git {' '.join(args)}: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def extract(commit, directory):
    """The commit's tree, fetched from origin, in the directory; nothing for
    no commit."""
    directory.mkdir()
    if commit is None:
        return
    git("fetch", "--quiet", "--no-tags", "--depth=1", "origin", commit)
    with tarfile.open(fileobj=io.BytesIO(git("archive", "--format=tar", commit))) as tar:
        tar.extractall(directory, filter="data")


def main(book_toml, record, dry_run):
    repository = environment("GITHUB_REPOSITORY")
    ref = os.environ.get("GITHUB_REF", "refs/heads/main")
    if ref != "refs/heads/main" and not dry_run:
        raise Fail(f"submits from main only, not from {ref}: its record would not count")
    event = os.environ.get("GITHUB_EVENT_PATH")
    if event:
        with open(event, encoding="utf-8") as f:
            check(json.load(f).get("build") or {})
    now = newest_built(api(f"/repos/{repository}/pages/builds?per_page=100"))
    before = submitted(repository)
    print(f"indexnow: published {now}, submitted last {before or 'nothing on record'}")
    with tempfile.TemporaryDirectory() as temp:
        published, last = Path(temp, "published"), Path(temp, "submitted")
        extract(now, published)
        extract(before, last)
        indexnow.main(book_toml, published, last, dry_run)
    if not dry_run:
        Path(record).write_text(f"{now}\n", encoding="utf-8")


if __name__ == "__main__":
    args = sys.argv[1:]
    dry_run = args[:1] == ["--dry-run"]
    if len(args) != 2 + dry_run:
        sys.exit(__doc__)
    try:
        main(*args[dry_run:], dry_run)
    except Fail as e:
        sys.exit(f"indexnow: {e}")
