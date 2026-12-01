"""The player guide stays in sync between English and French (docs/running-gta6.md, docs/fr/lancer-gta6.md)."""
import re
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
GUIDES = {"en": REPO / "docs" / "running-gta6.md", "fr": REPO / "docs" / "fr" / "lancer-gta6.md"}
LINK_TO_HEADING = re.compile(r"\]\(#([^)]+)\)")


def heading_levels(text):
    return [len(m) for m in re.findall(r"^(#+) ", text, re.M)]


def table_row_count(text):
    return sum(1 for line in text.splitlines() if line.startswith("|"))


def code_fence_count(text):
    return sum(1 for line in text.splitlines() if line.lstrip().startswith("```"))


def numbered_step_count(text):
    return len(re.findall(r"^\s*\d+\. ", text, re.M))


def slug(heading):
    """GitHub's anchor for a heading: lower case, punctuation dropped, spaces as dashes."""
    return re.sub(r"[^\w\- ]", "", heading.strip().lower()).replace(" ", "-")


def broken_anchors(text):
    anchors = {slug(h) for h in re.findall(r"^#+ (.*)$", text, re.M)}
    return sorted(a for a in set(LINK_TO_HEADING.findall(text)) if a not in anchors)


@pytest.fixture(scope="module")
def texts():
    return {lang: path.read_text(encoding="utf-8") for lang, path in GUIDES.items()}


@pytest.mark.parametrize("measure", [heading_levels, table_row_count, code_fence_count, numbered_step_count],
                         ids=["headings", "table-rows", "code-blocks", "numbered-steps"])
def test_same_structure_in_both_languages(texts, measure):
    assert measure(texts["fr"]) == measure(texts["en"])


@pytest.mark.parametrize("lang", sorted(GUIDES))
def test_links_to_headings_resolve(texts, lang):
    assert broken_anchors(texts[lang]) == []


def test_slug_keeps_accents_and_drops_punctuation():
    assert slug("Mod menu (F8)") == "mod-menu-f8"
    assert slug("Les réglages qui comptent") == "les-réglages-qui-comptent"


def test_a_link_to_a_missing_heading_is_found():
    assert broken_anchors("## Getting started\n[a](#getting-started) [b](#quick-start)\n") == ["quick-start"]
