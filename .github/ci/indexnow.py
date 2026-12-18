#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Tells the search engines behind IndexNow which pages of the book a
deployment changed:

    indexnow.py [--dry-run] BOOK_TOML HTML_DIR LIVE_DIR

HTML_DIR is the book as published, after book-seo.py, and LIVE_DIR the site
as it was published before. A page in HTML_DIR's sitemap.xml counts as
changed if LIVE_DIR has no file of the same bytes. A page only LIVE_DIR's
sitemap names is gone, which the engines are told as well.

The pages are submitted once the site serves the new build and the key, since
an engine may fetch a page the moment it hears of it. HTML_DIR is to be what
GitHub Pages reports built: the site is then waited for only as long as its
cache may hold the build before. --dry-run stops after listing them.

The site's address is `output.html.cname` in BOOK_TOML. The key is public:
the engines accept a submission because the site serves KEY in KEY.txt,
which is in book/src.
"""

import html
import json
import re
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

KEY = "3a87ea9fa84a451a98ae86fd1d580fe3"
ENDPOINT = "https://api.indexnow.org/indexnow"
USER_AGENT = "indexnow-submit"
# How long the site may serve a build GitHub Pages has replaced (it answers
# with max-age=600), and how often to look.
SERVED_WITHIN = 600
SERVED_EVERY = 15
SUBMIT_ATTEMPTS = 3
REQUEST_TIMEOUT = 30


class Fail(Exception):
    pass


def pages(directory, site):
    """The file behind each URL in the directory's sitemap.xml."""
    sitemap = directory / "sitemap.xml"
    if not sitemap.is_file():
        return {}
    locs = re.findall(r"<loc>([^<]*)</loc>", sitemap.read_text(encoding="utf-8"))
    urls = [html.unescape(loc) for loc in locs]
    for url in urls:
        if not url.startswith(site):
            raise Fail(f"{sitemap}: {url} is not under {site}")
    return {url: directory / (url[len(site) :] or "index.html") for url in urls}


def fetch(url):
    """The status and body the site answers a GET of the URL with."""
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    try:
        with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def wait_until_served(url, body):
    """Returns once the site answers the URL with the body, or with a 404 if
    the body is None."""
    deadline = time.monotonic() + SERVED_WITHIN
    while True:
        try:
            status, served = fetch(url)
        except OSError as e:
            status, served = None, None
            print(f"indexnow: {url}: {e}")
        if (status == 404) if body is None else (status == 200 and served == body):
            return
        if time.monotonic() >= deadline:
            raise Fail(f"{url}: the site did not serve the published build within {SERVED_WITHIN} seconds")
        time.sleep(SERVED_EVERY)


def submit(site, urls):
    host = site.removeprefix("https://").rstrip("/")
    body = json.dumps(
        {"host": host, "key": KEY, "keyLocation": f"{site}{KEY}.txt", "urlList": urls}
    ).encode()
    headers = {"Content-Type": "application/json; charset=utf-8", "User-Agent": USER_AGENT}
    for attempt in range(1, SUBMIT_ATTEMPTS + 1):
        request = urllib.request.Request(ENDPOINT, data=body, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT) as response:
                status, answer = response.status, response.read()
        except urllib.error.HTTPError as e:
            status, answer = e.code, e.read()
        except OSError as e:
            status, answer = None, str(e).encode()
        # 202: accepted, the key is yet to be checked.
        if status in (200, 202):
            return
        answer = answer.decode(errors="replace").strip()
        # 429: too many requests. Short of that, only a server's or the
        # network's failure may pass.
        lasting = status is not None and status < 500 and status != 429
        if lasting or attempt == SUBMIT_ATTEMPTS:
            raise Fail(f"{ENDPOINT} answered {status}: {answer}")
        print(f"indexnow: attempt {attempt}: {status}: {answer}")
        time.sleep(SERVED_EVERY)


def main(book_toml, html_dir, live_dir, dry_run):
    with open(book_toml, "rb") as f:
        config = tomllib.load(f)
    try:
        site = f"https://{config['output']['html']['cname']}/"
    except KeyError as missing:
        raise Fail(f"{book_toml}: no {missing}") from None

    html_dir, live_dir = Path(html_dir), Path(live_dir)
    key_file = html_dir / f"{KEY}.txt"
    if not key_file.is_file() or key_file.read_text(encoding="utf-8").strip() != KEY:
        raise Fail(f"{key_file}: does not hold the key")
    built = pages(html_dir, site)
    if not built:
        raise Fail(f"{html_dir}: no sitemap.xml naming its pages")
    live = pages(live_dir, site)

    changed = []
    for url, path in built.items():
        old = live_dir / path.relative_to(html_dir)
        if not old.is_file() or old.read_bytes() != path.read_bytes():
            changed.append(url)
    gone = [url for url in live if url not in built]
    for url in changed:
        print(f"indexnow: changed: {url}")
    for url in gone:
        print(f"indexnow: gone: {url}")
    if not changed and not gone:
        print("indexnow: no page changed")
        return
    if dry_run:
        return

    if changed:
        wait_until_served(changed[-1], built[changed[-1]].read_bytes())
    else:
        wait_until_served(gone[-1], None)
    wait_until_served(f"{site}{KEY}.txt", key_file.read_bytes())
    submit(site, changed + gone)
    print(f"indexnow: submitted {len(changed) + len(gone)} pages")


if __name__ == "__main__":
    args = sys.argv[1:]
    dry_run = args[:1] == ["--dry-run"]
    if len(args) != 3 + dry_run:
        sys.exit(__doc__)
    try:
        main(*args[dry_run:], dry_run)
    except Fail as e:
        sys.exit(f"indexnow: {e}")
