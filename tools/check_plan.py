"""Check repository links and requirement ownership. No third-party dependencies."""

import re
from collections import Counter
from pathlib import Path

root = Path(__file__).resolve().parents[1]


def require(condition, reason):
    if not condition:
        raise SystemExit(reason)


def rows(name, prefix, width):
    for line in (root / name).read_text(encoding="utf-8").splitlines():
        if line.startswith("| " + prefix):
            cells = [s.strip() for s in line.strip("|").split("|")]
            require(len(cells) == width and all(cells), f"{name}: {line}")
            yield cells


requirements = [cells[0] for cells in rows("REQUIREMENTS.md", "REQ-", 3)]
require(requirements and len(requirements) == len(set(requirements)), "Missing or duplicate requirements")
require(all(re.fullmatch(r"REQ-\d{2,}", r) for r in requirements), "Bad requirement ID")
owners = Counter()
stages = {}
for key, status, deps, ids, _, evidence in rows("SWARM.md", "SWARM-", 6):
    require(re.fullmatch(r"SWARM-\d{3,}", key) and key not in stages, key)
    require(status in {"DONE", "WIP", "PLAN", "NEXT", "BLOCKED"}, f"{key}: bad status")
    for parent in [] if deps == "—" else deps.split(", "):
        require(parent in stages, f"{key}: unknown or forward dependency {parent}")
        if status in {"DONE", "NEXT", "WIP"}:
            require(stages[parent] == "DONE", f"{key}: waiting for {parent}")
    if status == "DONE":
        require(re.search(r"\[.+?\]\(.+?\)", evidence), f"{key}: link evidence")
    owners.update(ids.split(", "))
    stages[key] = status

require(Counter(requirements) == owners, f"Check coverage: missing {Counter(requirements)-owners}, extra {owners-Counter(requirements)}")
for doc in [*root.glob("*.md"), *(root / "docs").rglob("*.md")]:
    for link in re.findall(r"\]\(([^)]+)\)", doc.read_text(encoding="utf-8")):
        if link.startswith(("https://", "http://", "#")):
            continue
        target = (doc.parent / link.split("#")[0]).resolve()
        require(root in target.parents and target.is_file(), f"{doc.name}: bad link {link}")

print(f"Plan OK. {len(requirements)} requirements, {len(stages)} stages, {list(stages.values()).count('DONE')} closed. Local file links OK.")
