"""Offline check of repository links, explicit anchors and embedded architecture."""

from html.parser import HTMLParser
from pathlib import Path
import re
from urllib.parse import unquote, urlsplit
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"
OVERVIEW = DOCS / "antcolony-overview.html"
ARCHITECTURE = DOCS / "agent-ant-architecture.svg"


class Page(HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.file = file
        self.ids = set()
        self.links = []
        text = file.read_text(encoding="utf-8")
        if file.suffix == ".md":
            text = re.sub(r"^ *```.*?^ *``` *$", "", text, flags=re.M | re.S)
            text = re.sub(r"`[^`\n]*`", "", text)
            self.links.extend(re.findall(r"\]\(([^)\s]+)\)", text))
            self.links.extend(re.findall(r"^\[[^]]+\]:\s+(\S+)", text, flags=re.M))
            text = "\n".join(re.findall(r"<a\s+id=[^>]+>", text))
        self.feed(text)
        self.close()

    def handle_starttag(self, tag, attrs):
        for name, value in attrs:
            if not value:
                continue
            if name == "id":
                if value in self.ids:
                    raise ValueError(f"{self.file.name}: duplicate id {value}")
                self.ids.add(value)
            elif name in {"href", "src"}:
                self.links.append(value)
            elif name in {"aria-labelledby", "aria-describedby", "aria-controls"}:
                self.links.extend("#" + target for target in value.split())
            self.links.extend(re.findall(r"url\((#[^)]*)\)", value))

    def check(self, pages):
        count = 0
        for link in self.links:
            url = urlsplit(link)
            if url.scheme or url.netloc:
                continue
            target = (self.file.parent / unquote(url.path)).resolve() if url.path else self.file
            if not target.is_relative_to(ROOT) or not target.exists():
                raise ValueError(f"{self.file.relative_to(ROOT)}: missing local target {link}")
            if url.fragment and (target not in pages or unquote(url.fragment) not in pages[target].ids):
                raise ValueError(f"{self.file.relative_to(ROOT)}: missing anchor {link}")
            count += 1
        return count


def main():
    files = [ROOT / "README.md", *DOCS.rglob("*.md"), *(ROOT / "ops").rglob("*.md"),
             *(ROOT / "deploy").rglob("*.md"), OVERVIEW, ARCHITECTURE]
    pages = {file: Page(file) for file in files}
    count = sum(page.check(pages) for page in pages.values())
    overview = OVERVIEW.read_text(encoding="utf-8")
    if overview.count(ARCHITECTURE.read_text(encoding="utf-8").strip()) != 1:
        raise ValueError("overview must contain the current architecture SVG exactly once")
    diagrams = re.findall(r"<svg\b.*?</svg>", overview, flags=re.S)
    for svg in diagrams:
        ET.fromstring(svg)
    print(f"Docs: {len(files)} files, {count} local references, {len(diagrams)} inline SVGs OK")


if __name__ == "__main__":
    main()
