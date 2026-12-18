#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Runs indexnow.py against a server on this machine standing in for the
site and for the IndexNow endpoint."""

import importlib.util
import json
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

spec = importlib.util.spec_from_file_location("indexnow", Path(__file__).with_name("indexnow.py"))
indexnow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(indexnow)

# What the endpoint is to answer next, and what it and the site were asked.
answers = []
posts = []
gets = []


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        posts.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.send_response(answers.pop(0))
        self.end_headers()
        self.wfile.write(b"why")

    def do_GET(self):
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
indexnow.SUBMIT_EVERY = 0.01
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

print("indexnow-selftest: passed")
