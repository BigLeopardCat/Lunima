"""Check language switches, repository links, and section links in Lunima documentation."""

import re
import sys
import unicodedata
from functools import cache
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
GITHUB_PATH = "https://github.com/BigLeopardCat/Lunima/"
CHINESE = ".zh-CN.md"
LINK = re.compile(r"\]\(([^\s()]+)\)")


def prose(page):
    fence = ""
    for number, line in enumerate(page.read_text(encoding="utf-8").splitlines(), 1):
        marker = re.match(r"^ {0,3}(`{3,}|~{3,})", line)
        if marker:
            if not fence:
                fence = marker[1]
            elif marker[1].startswith(fence):
                fence = ""
        elif not fence and line.strip():
            yield number, line


@cache
def headings(page):
    anchors = set()
    for _, line in prose(page):
        heading = re.match(r"^#{1,6}\s+(.+)", line)
        if heading:
            slug = "".join(
                char
                for char in heading[1].strip().lower()
                if char in " -_" or unicodedata.category(char)[0] in "LMN"
            ).replace(" ", "-")
            anchor = slug
            suffix = 0
            while anchor in anchors:
                suffix += 1
                anchor = f"{slug}-{suffix}"
            anchors.add(anchor)
    return anchors


def local_target(page, link):
    for kind in ("blob", "tree"):
        prefix = GITHUB_PATH + kind + "/main/"
        if link.startswith(prefix):
            link = "/" + link[len(prefix) :]
            break
    url = urlsplit(link)
    if url.scheme or url.netloc:
        return None, ""
    path = unquote(url.path)
    if path.startswith("/"):
        target = ROOT / path.lstrip("/")
    else:
        target = page.parent / path if path else page
    return target.resolve(), unquote(url.fragment)


def main():
    patterns = (
        "README*.md",
        "CONTRIBUTING*.md",
        "AGENTS*.md",
        "docs/**/*.md",
        "sdk/python/README*.md",
        "apps/desktop/*.md",
        "sdk/python/docs/**/*.md",
        "examples/**/README*.md",
    )
    pages = {page for pattern in patterns for page in ROOT.glob(pattern)}
    links = 0
    errors = []
    for page in sorted(pages):
        name = page.name
        chinese = name.endswith(CHINESE)
        sibling = (
            page.with_name(name.removesuffix(CHINESE) + ".md")
            if chinese
            else page.with_suffix(CHINESE)
        )
        lines = list(prose(page))
        switch = lines[1][0] if len(lines) > 1 and sibling in pages else 0
        targets = (
            [local_target(page, link)[0] for link in LINK.findall(lines[1][1])]
            if switch
            else []
        )
        if (not chinese or sibling in pages) and sibling not in targets:
            errors.append(
                f"{page.relative_to(ROOT)}: missing linked translation below the title"
            )
        for number, line in lines:
            for link in LINK.findall(line):
                target, fragment = local_target(page, link)
                if target is None:
                    continue
                links += 1
                problem = None
                if not target.exists():
                    problem = "missing target"
                elif (
                    target in pages
                    and number != switch
                    and chinese != target.name.endswith(CHINESE)
                ):
                    problem = "link switches language"
                elif (
                    target.suffix == ".md"
                    and fragment
                    and fragment not in headings(target)
                ):
                    problem = "missing section"
                if problem:
                    errors.append(
                        f"{page.relative_to(ROOT)}:{number}: {problem}: {link}"
                    )
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked {len(pages)} documentation pages and {links} repository links.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
