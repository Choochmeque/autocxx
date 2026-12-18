#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Runs indexnow.py and indexnow-published.py against a server on this
machine standing in for the site, the IndexNow endpoint and the GitHub API,
and a git repository standing in for gh-pages."""

import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "indexnow_published", Path(__file__).with_name("indexnow-published.py")
)
published = importlib.util.module_from_spec(spec)
spec.loader.exec_module(published)
indexnow = published.indexnow

# What the endpoint is to answer next, and what it and the site were asked.
answers = []
posts = []
gets = []
# What the GitHub API answers each path with (bytes as they are, a str as a
# redirect to it, anything else as JSON), and the token each path was sent.
github = {}
tokens = []


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        posts.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.send_response(answers.pop(0))
        self.end_headers()
        self.wfile.write(b"why")

    def do_GET(self):
        if self.path.startswith(("/repos/", "/blob/")):
            tokens.append((self.path, self.headers["Authorization"]))
            answer = github.get(self.path)
            if isinstance(answer, str):
                self.send_response(302)
                self.send_header("Location", f"{here}{answer}")
                self.end_headers()
                return
            self.send_response(404 if answer is None else 200)
            self.end_headers()
            if not isinstance(answer, bytes):
                answer = json.dumps(answer or {"message": "Not Found"}).encode()
            self.wfile.write(answer)
            return
        gets.append(self.path)
        if self.path == "/gone.html":
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        # The old build twice, then the new one.
        self.wfile.write(b"old" if len(gets) < 3 else b"new")


def fails(what, *args):
    try:
        what(*args)
    except indexnow.Fail as e:
        return str(e)
    sys.exit(f"indexnow-selftest: {what.__name__}{args} did not fail")


server = HTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
here = f"http://127.0.0.1:{server.server_port}"
indexnow.ENDPOINT = f"{here}/indexnow"
indexnow.SERVED_EVERY = 0.01
site = "https://example.test/"
urls = [f"{site}a.html"]

# A server's failure and a rate limit are tried again.
answers += [503, 429, 202]
indexnow.submit(site, urls)
assert posts == 3 * [
    {
        "host": "example.test",
        "key": indexnow.KEY,
        "keyLocation": f"{site}{indexnow.KEY}.txt",
        "urlList": urls,
    }
], posts

# A refusal is not, and three failures are the end.
del posts[:]
answers += [403]
assert "403" in fails(indexnow.submit, site, urls)
answers += [500, 500, 500]
assert "500" in fails(indexnow.submit, site, urls)
assert len(posts) == 4, posts

# The site is asked until it serves the new build, or no page.
indexnow.wait_until_served(f"{here}/a.html", b"new")
assert gets == 3 * ["/a.html"], gets
indexnow.wait_until_served(f"{here}/gone.html", None)
indexnow.SERVED_WITHIN = 0.05
assert "did not serve" in fails(indexnow.wait_until_served, f"{here}/a.html", b"never")

# A sitemap's URLs are unescaped and mapped to the files behind them.
with tempfile.TemporaryDirectory() as directory:
    directory = Path(directory)
    (directory / "sitemap.xml").write_text(
        f"<urlset><url><loc>{site}</loc></url><url><loc>{site}a&amp;b.html</loc></url></urlset>",
        encoding="utf-8",
    )
    assert indexnow.pages(directory, site) == {
        site: directory / "index.html",
        f"{site}a&b.html": directory / "a&b.html",
    }
    assert indexnow.pages(directory / "none", site) == {}
    assert "not under" in fails(indexnow.pages, directory, "https://other.test/")


def build(commit, status, created, error=None):
    return {
        "commit": commit,
        "status": status,
        "created_at": f"2026-12-18T{created}:00Z",
        "error": {"message": error},
    }


def record(number, created, branch="main", expired=False):
    return {
        "id": number,
        "expired": expired,
        "created_at": f"2026-12-18T{created}:00Z",
        "archive_download_url": f"{here}/repos/owner/repo/actions/artifacts/{number}/zip",
        "workflow_run": {"head_branch": branch},
    }


def zipped(**files):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        for name, text in files.items():
            archive.writestr(name, text)
    return data.getvalue()


# The published build is the newest built one; one still building waits for
# its own run, and the newest failing fails the run.
builds = [build("c3", "building", "12:00"), build("c1", "built", "10:00"), build("c2", "built", "11:00")]
assert published.newest_built(builds) == "c2"
assert "built nothing" in fails(published.newest_built, builds[:1])
assert "built nothing" in fails(published.newest_built, [])
errored = [*builds, build("c4", "errored", "13:00", "no space")]
assert "could not build c4: no space" in fails(published.newest_built, errored)

os.environ["GITHUB_API_URL"] = here
os.environ["GITHUB_REPOSITORY"] = "owner/repo"
os.environ["GH_TOKEN"] = "token"
os.environ["GITHUB_REF"] = "refs/heads/main"
records = f"/repos/owner/repo/actions/artifacts?name={published.RECORD_NAME}&per_page=100&page=1"
records_2 = records.removesuffix("1") + "2"
pages_builds = "/repos/owner/repo/pages/builds?per_page=100"

# What was submitted last is the commit in the newest record of a run on
# main, downloaded where the API redirects to without the token.
github[records] = {"artifacts": []}
assert published.submitted("owner/repo") is None
github[records] = {
    "artifacts": [
        record(1, "10:00"),
        record(2, "11:00"),
        record(3, "12:00", branch="other"),
        record(4, "13:00", expired=True),
        record(5, "09:00"),
    ]
}
# A full page asks for the next.
full = [record(10 + n, "08:00") for n in range(95)]
github[records]["artifacts"] += full
github[records_2] = {"artifacts": [record(6, "11:30", expired=True)]}
github["/repos/owner/repo/actions/artifacts/2/zip"] = "/blob/2"
github["/blob/2"] = zipped(submitted="a" * 40 + "\n")
del tokens[:]
assert published.submitted("owner/repo") == "a" * 40
assert tokens == [
    (records, "Bearer token"),
    (records_2, "Bearer token"),
    ("/repos/owner/repo/actions/artifacts/2/zip", "Bearer token"),
    ("/blob/2", None),
], tokens
github["/blob/2"] = zipped(submitted="a" * 40, other="")
assert "not one commit" in fails(published.submitted, "owner/repo")
github["/blob/2"] = zipped(submitted="main")
assert "not a commit" in fails(published.submitted, "owner/repo")
github["/blob/2"] = b"not a zip"
assert "artifact 2" in fails(published.submitted, "owner/repo")
del github["/blob/2"]
assert "answered 404" in fails(published.submitted, "owner/repo")

os.environ["GITHUB_API_URL"] = "http://127.0.0.1:1"
assert "127.0.0.1:1" in fails(published.api, records)
os.environ["GITHUB_API_URL"] = here
del os.environ["GH_TOKEN"]
assert "GH_TOKEN is not set" in fails(published.api, records)
os.environ["GH_TOKEN"] = "token"


def commit(repository, files):
    for name, text in files.items():
        (repository / name).write_text(text, encoding="utf-8")
    subprocess.run(["git", "-C", repository, "add", "--all"], check=True)
    subprocess.run(
        ["git", "-C", repository, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "deploy"],
        check=True,
    )
    return subprocess.run(
        ["git", "-C", repository, "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()


def sitemap(*names):
    urls = "".join(f"<url><loc>{site}{name}</loc></url>" for name in names)
    return f"<urlset>{urls}</urlset>"


# From what was submitted last to what Pages has built, through gh-pages
# fetched from origin; a deployment Pages never built does not count.
with tempfile.TemporaryDirectory() as directory:
    directory = Path(directory)
    origin, checkout = directory / "origin", directory / "checkout"
    origin.mkdir()
    subprocess.run(["git", "init", "--quiet", "-b", "gh-pages", origin], check=True)
    key = {f"{indexnow.KEY}.txt": indexnow.KEY}
    pages = {"a.html": "a", "b.html": "b", "d.html": "d"}
    first = commit(origin, {**key, **pages, "sitemap.xml": sitemap(*pages)})
    (origin / "d.html").unlink()
    commit(origin, {"a.html": "a2", "sitemap.xml": sitemap("a.html", "b.html")})
    second = commit(origin, {"b.html": "b2", "c.html": "c", "sitemap.xml": sitemap("a.html", "b.html", "c.html")})
    subprocess.run(["git", "init", "--quiet", checkout], check=True)
    subprocess.run(["git", "-C", checkout, "remote", "add", "origin", origin], check=True)
    book_toml = directory / "book.toml"
    book_toml.write_text('[output.html]\ncname = "example.test"\n', encoding="utf-8")
    event = directory / "event.json"
    os.environ["GITHUB_EVENT_PATH"] = str(event)
    kept = directory / "submitted"
    github[pages_builds] = [build(second, "built", "11:00"), build(first, "built", "10:00")]
    github[records] = {"artifacts": [record(2, "10:30")]}
    github["/repos/owner/repo/actions/artifacts/2/zip"] = zipped(submitted=first)

    def run(dry_run=True, trigger=None):
        event.write_text(json.dumps({"build": trigger or github[pages_builds][0]}), encoding="utf-8")
        output = io.StringIO()
        cwd = Path.cwd()
        os.chdir(checkout)
        try:
            with contextlib.redirect_stdout(output):
                published.main(book_toml, kept, dry_run)
        finally:
            os.chdir(cwd)
        return output.getvalue()

    output = run()
    assert f"published {second}, submitted last {first}" in output, output
    for name in "abc":
        assert f"changed: {site}{name}.html" in output, output
    assert f"gone: {site}d.html" in output, output
    assert not kept.exists(), "a dry run kept a record"

    # Submitted once served, deleted pages included; then kept on record.
    served = []
    indexnow.wait_until_served = lambda url, body: served.append(url)
    indexnow.submit = lambda to, urls: posts.append(urls)
    del posts[:]
    run(dry_run=False)
    assert served == [f"{site}c.html", f"{site}{indexnow.KEY}.txt"], served
    assert posts == [[f"{site}{name}.html" for name in "abcd"]], posts
    assert kept.read_text(encoding="utf-8") == f"{second}\n"
    kept.unlink()

    # Not from a branch, which would leave a record no run reads.
    os.environ["GITHUB_REF"] = "refs/heads/other"
    assert "main only" in fails(run, False)
    assert f"published {second}" in run()
    os.environ["GITHUB_REF"] = "refs/heads/main"

    # Nothing published since the last submission; the record is kept again.
    github["/repos/owner/repo/actions/artifacts/2/zip"] = zipped(submitted=second)
    assert "no page changed" in run(dry_run=False)
    assert kept.read_text(encoding="utf-8") == f"{second}\n"

    # With nothing on record, every page is new.
    github[records] = {"artifacts": []}
    output = run()
    assert "submitted last nothing on record" in output, output
    assert output.count("changed: ") == 3 and "gone: " not in output, output

    # The build that started the run failed, although a later one did not.
    trigger = build("c9", "errored", "11:40", "timed out")
    assert "could not build c9: timed out" in fails(run, True, trigger)

    # A commit origin does not have.
    github[pages_builds] = [build("0" * 40, "built", "11:00")]
    assert "git fetch" in fails(run)

print("indexnow-selftest: passed")
