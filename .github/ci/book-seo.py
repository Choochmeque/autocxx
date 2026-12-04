#!/usr/bin/env python3
# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Adds what search engines look for to the book mdBook has built:

    book-seo.py BOOK_TOML HTML_DIR

Every chapter gets a canonical URL and a description taken from its opening
paragraph, in place of the book-wide one mdBook repeats on every page. The
front page keeps the book's description and is titled with the book's title
alone. Pages that are not chapters are marked noindex. A sitemap.xml and a
robots.txt naming it are written next to the pages.

Every chapter also gets the Open Graph and Twitter tags a link preview is
built from, showing SOCIAL_CARD, and names TOUCH_ICON as its icon for a
phone's home screen. The front page says in JSON-LD what the site and the
project are.

Pages without a diagram lose the mermaid scripts mdBook adds to every page:
they are over a megabyte that only a page with a diagram uses.

The book's title in the bar above every page stops being an <h1>, which
leaves each chapter's own heading as the only one on its page.

Every page carries the table of contents as links in its own HTML, for
readers and crawlers that run no scripts. mdBook builds the sidebar with a
script and otherwise falls back to a frame, so without one a page links to
almost none of the others.

The site's address is `output.html.cname` in BOOK_TOML. Anything in mdBook's
output that is not as expected is an error, never a page left as it was.
"""

import html
import json
import re
import sys
import tomllib
from html.parser import HTMLParser
from pathlib import Path

# Pages mdBook writes that are not chapters.
NOT_CHAPTERS = {"404.html", "print.html", "toc.html"}
DESCRIPTION_MAX = 160
# A shorter opening paragraph is joined with the ones after it.
DESCRIPTION_MIN = 80
NOINDEX = '<meta name="robots" content="noindex">'
# In book/src, so mdBook copies it next to the pages. 1200x630.
SOCIAL_CARD = "social-card.png"
SOCIAL_CARD_ALT = "autocxx: Rust and C++ interop"
# Also in book/src. 180x180 and opaque, as iOS wants for a home screen icon.
TOUCH_ICON = "apple-touch-icon.png"
# How mdbook-mermaid marks a diagram, and the scripts (book.toml's
# additional-js, with mdBook's content hash in the name) that draw it.
MERMAID_DIAGRAM = '<pre class="mermaid">'
# The book's title in the menu bar. mdBook styles and scripts it by its class.
MENU_TITLE = r'<h1 class="menu-title">(.*?)</h1>'
# The sidebar mdBook shows without scripts, and the list toc.html holds.
SIDEBAR_FRAME = r'<iframe class="sidebar-iframe-outer" src="[^"]*toc\.html"></iframe>'
CONTENTS = r'<ol class="chapter">.*</ol>'
MERMAID_SCRIPT = r'[ \t]*<script src="(?:\.\./)*mermaid[^"/]*\.js"></script>\n'


class Fail(Exception):
    pass


class OpeningParagraphs(HTMLParser):
    """Collects the text of the <p> elements directly inside <main>."""

    VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "wbr"}

    def __init__(self):
        super().__init__()
        self.stack = []
        self.paragraphs = []
        # Length of the stack inside the paragraph being collected.
        self.inside = None

    def handle_starttag(self, tag, attrs):
        if tag in self.VOID:
            return
        self.stack.append(tag)
        if tag == "p" and self.stack[-2:-1] == ["main"] and self.inside is None:
            self.paragraphs.append("")
            self.inside = len(self.stack)

    def handle_endtag(self, tag):
        if tag in self.stack:
            while self.stack.pop() != tag:
                pass
        if self.inside is not None and len(self.stack) < self.inside:
            self.inside = None

    def handle_data(self, data):
        if self.inside is not None:
            self.paragraphs[-1] += data


def describe(page):
    """A description of at most DESCRIPTION_MAX characters from the page's
    opening paragraphs, or None if it has none."""
    parser = OpeningParagraphs()
    parser.feed(page)
    text = ""
    for paragraph in parser.paragraphs:
        text = " ".join((text + " " + paragraph).split())
        if len(text) >= DESCRIPTION_MIN:
            break
    if not text:
        return None
    if len(text) <= DESCRIPTION_MAX:
        return text
    cut = text[: DESCRIPTION_MAX + 1]
    sentence = max(cut.rfind(". "), cut.rfind("! "), cut.rfind("? "))
    if sentence >= DESCRIPTION_MIN:
        return cut[: sentence + 1]
    return cut[: cut.rfind(" ", 0, DESCRIPTION_MAX)].rstrip(",;:") + "…"


def replace_once(page, pattern, replacement, name, what):
    page, count = re.subn(pattern, lambda _: replacement, page)
    if count != 1:
        raise Fail(f"{name}: expected one {what}, found {count}")
    return page


def add_to_head(page, tags, name):
    return replace_once(
        page, r"[ \t]*</head>", "".join(f"        {tag}\n" for tag in tags) + "    </head>", name, "</head>"
    )


def contents(html_dir):
    """The table of contents from toc.html, its links relative to the book's
    root and opening in the page they are on, not in a frame's parent."""
    toc = (html_dir / "toc.html").read_text(encoding="utf-8")
    found = re.findall(CONTENTS, toc, re.DOTALL)
    if len(found) != 1:
        raise Fail(f"toc.html: expected one table of contents, found {len(found)}")
    links, count = re.subn(r' target="_parent"', "", found[0])
    if count == 0 or count != links.count("<a "):
        raise Fail("toc.html: its links are not as expected")
    # The class the sidebar's own, script-filled box is styled by.
    return f'<div class="sidebar-scrollbox">{links}</div>'


def social_tags(url, title, description, image, front_page):
    properties = {
        "og:type": "website" if front_page else "article",
        "og:site_name": "autocxx",
        "og:title": title,
        "og:description": description,
        "og:url": url,
        "og:image": image,
        "og:image:width": "1200",
        "og:image:height": "630",
        "og:image:alt": SOCIAL_CARD_ALT,
    }
    tags = [f'<meta property="{k}" content="{html.escape(v)}">' for k, v in properties.items()]
    tags.append('<meta name="twitter:card" content="summary_large_image">')
    return tags


def structured_data(site, description, repository):
    graph = [
        {"@type": "WebSite", "name": "autocxx", "url": site},
        {
            "@type": "SoftwareSourceCode",
            "name": "autocxx",
            "description": description,
            "url": site,
            "codeRepository": repository,
            "programmingLanguage": ["Rust", "C++"],
        },
    ]
    data = json.dumps({"@context": "https://schema.org", "@graph": graph})
    # Nothing in the data may close the script element early.
    return f'<script type="application/ld+json">{data.replace("</", "<\\/")}</script>'


def main(book_toml, html_dir):
    with open(book_toml, "rb") as f:
        config = tomllib.load(f)
    try:
        site = f"https://{config['output']['html']['cname']}/"
        title = config["book"]["title"]
        book_description = config["book"]["description"]
        repository = config["output"]["html"]["git-repository-url"]
    except KeyError as missing:
        raise Fail(f"{book_toml}: no {missing}") from None

    html_dir = Path(html_dir)
    names = sorted(p.relative_to(html_dir).as_posix() for p in html_dir.rglob("*.html"))
    if "index.html" not in names or not NOT_CHAPTERS <= set(names):
        raise Fail(f"{html_dir}: not a book mdBook has built")
    for image in (SOCIAL_CARD, TOUCH_ICON):
        if not (html_dir / image).is_file():
            raise Fail(f"{html_dir}: no {image}")

    toc = contents(html_dir)
    urls = []
    mermaid_scripts = 0
    for name in names:
        path = html_dir / name
        page = path.read_text(encoding="utf-8")
        if MERMAID_DIAGRAM in page:
            mermaid_scripts += len(re.findall(MERMAID_SCRIPT, page))
        else:
            page, removed = re.subn(MERMAID_SCRIPT, "", page)
            mermaid_scripts += removed
        # toc.html, the sidebar for browsers without scripts, has no menu bar.
        if name != "toc.html":
            page, count = re.subn(MENU_TITLE, r'<div class="menu-title">\1</div>', page)
            if count != 1:
                raise Fail(f"{name}: expected one menu bar title, found {count}")
            # 404.html sets a <base> at the root, whatever its own address.
            root = "" if name == "404.html" else "../" * name.count("/")
            page = replace_once(
                page, SIDEBAR_FRAME, toc.replace(' href="', f' href="{root}'), name, "sidebar frame"
            )
        if "</head>" not in page:
            # A redirect stub or the like: nothing to describe.
            raise Fail(f"{name}: no <head>")
        if name in NOT_CHAPTERS:
            if NOINDEX not in page:
                page = add_to_head(page, [NOINDEX], name)
            path.write_text(page, encoding="utf-8")
            continue
        if 'rel="canonical"' in page:
            raise Fail(f"{name}: already has a canonical URL")

        url = site + ("" if name == "index.html" else name)
        tags = [
            f'<link rel="canonical" href="{html.escape(url)}">',
            f'<link rel="apple-touch-icon" href="{html.escape(site + TOUCH_ICON)}">',
        ]
        if name == "index.html":
            description = book_description
            page = replace_once(
                page, r"<title>.*?</title>", f"<title>{html.escape(title)}</title>", name, "<title>"
            )
            tags.append(structured_data(site, description, repository))
        else:
            description = describe(page)
            if description is None:
                raise Fail(f"{name}: no opening paragraph to describe it by")
        page = replace_once(
            page,
            r'<meta name="description" content="[^"]*">',
            f'<meta name="description" content="{html.escape(description)}">',
            name,
            "description",
        )
        page_title = re.search(r"<title>(.*?)</title>", page)
        if page_title is None:
            raise Fail(f"{name}: no <title>")
        tags += social_tags(
            url, html.unescape(page_title[1]), description, site + SOCIAL_CARD, name == "index.html"
        )
        page = add_to_head(page, tags, name)
        path.write_text(page, encoding="utf-8")
        urls.append(url)

    if mermaid_scripts == 0:
        raise Fail("no page loads mermaid: has mdBook changed how it names additional-js?")

    sitemap = ['<?xml version="1.0" encoding="UTF-8"?>']
    sitemap.append('<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">')
    sitemap += [f"  <url><loc>{html.escape(url)}</loc></url>" for url in urls]
    sitemap.append("</urlset>")
    (html_dir / "sitemap.xml").write_text("\n".join(sitemap) + "\n", encoding="utf-8")
    (html_dir / "robots.txt").write_text(
        f"User-agent: *\nAllow: /\n\nSitemap: {site}sitemap.xml\n", encoding="utf-8"
    )
    print(f"book-seo: {len(urls)} chapters at {site}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    try:
        main(*sys.argv[1:])
    except Fail as e:
        sys.exit(f"book-seo: {e}")
