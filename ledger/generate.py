#!/usr/bin/env python3
"""Generate ledger/rows.toml from docs/ledger.md and docs/design/18-sequencing.md.

The scar ledger is the source of truth for row IDs, slices and titles.
Section 18 of the design docs is the source of truth for owning milestones.
WA-8 is the only waiver: SAML is out of scope for 1.0 (decision D27, see
docs/design/19-decisions.md and docs/design/02-fixed-decisions-and-invariants.md).
"""

import argparse
import re
import sys
import tomllib
from pathlib import Path

WAIVER_ID = "WA-8"
WAIVER = {
    "decision": "D27",
    "reason": "SAML is out of scope for 1.0; Braid does not ship SAML (D27).",
}

MILESTONE_ORDER = [f"M{i}" for i in range(10)]
SOURCES = {
    "source_ledger": "docs/ledger.md",
    "source_sequencing": "docs/design/18-sequencing.md",
}

ID_RE = re.compile(r"^([A-Z]{2})-(\d+)$")
SLICE_RE = re.compile(r"^## Slice (\d+):\s*(.+)$")
RANGE_RE = re.compile(r"([A-Z]{2})-(\d+) to \1-(\d+)")
SINGLE_RE = re.compile(r"([A-Z]{2})-(\d+)")
TAG_RE = re.compile(r"\b(PBT|DST|TLA\+|DIFF|ADV|LOAD)(?![A-Za-z])")
CI_RE = re.compile(r"\bCI (?:matrix|check|fails)\b|\bCI:\s|\bin CI\b")


def first_sentence(text):
    text = " ".join(text.split())
    match = re.search(r"\.\s", text)
    if match:
        return text[: match.start()].strip()
    return text.rstrip(".").strip()


def parse_ledger(path):
    """Return rows in document order: id, slice, slice_title, title, kinds, test."""
    rows = []
    slice_number = None
    slice_title = None
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        heading = SLICE_RE.match(line.strip())
        if heading:
            slice_number = int(heading.group(1))
            slice_title = heading.group(2).strip()
            continue
        if not line.startswith("|"):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 6 or not ID_RE.match(cells[0]):
            continue
        if slice_number is None:
            raise ValueError(f"{path}: row {cells[0]} appears before any slice heading")
        kinds = sorted(set(TAG_RE.findall(cells[4])))
        if re.search(r"\bBuild check\b", cells[4]):
            kinds.append("BUILD-CHECK")
        if CI_RE.search(cells[4]):
            kinds.append("CI")
        rows.append(
            {
                "id": cells[0],
                "slice": slice_number,
                "slice_title": slice_title,
                "title": first_sentence(cells[1]),
                "kinds": kinds,
                "test": cells[4],
            }
        )
    if not rows:
        raise ValueError(f"{path}: no ledger rows found")
    return rows


def expand_assignment(text, all_ids):
    """Expand one milestone's ledger column into (primary, rechecked) ID sets.

    The first milestone that mentions an ID owns it. Later mentions are
    rechecks. Special cases in section 18 name whole families:
    M6 mentions "CI rows" and M7 mentions "MQ rows".
    """
    primary = []
    rechecked = []
    seen = set()
    for match in RANGE_RE.finditer(text):
        prefix, lo, hi = match.group(1), int(match.group(2)), int(match.group(3))
        for number in range(lo, hi + 1):
            row_id = f"{prefix}-{number}"
            if row_id in all_ids and row_id not in seen:
                primary.append(row_id)
                seen.add(row_id)
    for match in SINGLE_RE.finditer(text):
        row_id = f"{match.group(1)}-{match.group(2)}"
        if row_id in all_ids and row_id not in seen:
            primary.append(row_id)
            seen.add(row_id)
    # Family mentions with no explicit range.
    if re.search(r"\bCI rows\b", text):
        for row_id in all_ids:
            if row_id.startswith("CI-") and row_id not in seen:
                rechecked.append(row_id)
                seen.add(row_id)
    if re.search(r"\bMQ rows\b", text):
        for row_id in all_ids:
            if row_id.startswith("MQ-") and row_id not in seen:
                rechecked.append(row_id)
                seen.add(row_id)
    return primary, rechecked


def parse_milestones(path, all_ids):
    """Return {id: (milestone, [rechecked_in])} from the section 18 table."""
    assignments = {}
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        match = re.match(r"\|\s*\*\*(M\d+)\b[^*]*\*\*\s*\|", line)
        if not match:
            continue
        milestone = match.group(1)
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 4:
            continue
        ledger_column = cells[3]
        primary, rechecked = expand_assignment(ledger_column, all_ids)
        for row_id in primary:
            if row_id in assignments:
                assignments[row_id][1].append(milestone)
            else:
                assignments[row_id] = [milestone, []]
        for row_id in rechecked:
            if row_id in assignments:
                assignments[row_id][1].append(milestone)
            else:
                assignments[row_id] = [milestone, []]
    return {row_id: (value[0], value[1]) for row_id, value in assignments.items()}


def build_rows(ledger_rows, assignments):
    rows = []
    for row in ledger_rows:
        if row["id"] not in assignments:
            if row["id"] == WAIVER_ID:
                # WA-8 is waived at 1.0 (D27) and section 18 assigns it no
                # milestone. Record M9 so the row is due only at 1.0, where
                # the waiver applies.
                milestone, rechecked = "M9", []
            else:
                raise ValueError(f"{row['id']} has no owning milestone in section 18")
        else:
            milestone, rechecked = assignments[row["id"]]
        notes = []
        if "CI" in row["kinds"]:
            notes.append(
                "Test description mentions CI; see the Test column in docs/ledger.md. "
                "The scanner reports the row missing until a tagged test or "
                "build-check evidence appears."
            )
        if row["id"].startswith("CI-") and "M6" in rechecked:
            notes.append(
                "M3 owns CI-1 to CI-17 except agent-specific parts; "
                "agent-specific parts (agent trust tiers) are rechecked in M6."
            )
        if row["id"].startswith("MQ-") and "M7" in rechecked:
            notes.append("MQ rows are re-checked with stack units in the spec in M7.")
        if row["id"] == "RS-3" and "M7" in rechecked:
            notes.append("RS-3 is rechecked in M7 for stacked state.")
        if row["id"] == "SC-5" and "M9" in rechecked:
            notes.append("SC-5 is rechecked in M9 at the full design point.")
        if rechecked and row["id"] not in ("RS-3", "SC-5") and not row["id"].startswith(("CI-", "MQ-")):
            notes.append(f"Also listed in {', '.join(rechecked)} in section 18.")
        entry = {
            "id": row["id"],
            "slice": row["slice"],
            "slice_title": row["slice_title"],
            "title": row["title"],
            "milestone": milestone,
            "rechecked_in": rechecked,
            "kinds": row["kinds"],
            "notes": notes,
        }
        if row["id"] == WAIVER_ID:
            entry["waiver"] = dict(WAIVER)
        rows.append(entry)
    return rows


def expected_rows(ledger_path, sequencing_path):
    ledger_rows = parse_ledger(ledger_path)
    ids = [row["id"] for row in ledger_rows]
    if len(set(ids)) != len(ids):
        raise ValueError(f"{ledger_path}: duplicate ledger IDs")
    return build_rows(ledger_rows, parse_milestones(sequencing_path, ids))


def read_map(path):
    with path.open("rb") as handle:
        return tomllib.load(handle)


def current_milestone(data):
    meta = data.get("meta")
    current = meta.get("current_milestone") if isinstance(meta, dict) else None
    if current not in MILESTONE_ORDER:
        raise ValueError(f"[meta] current_milestone must be one of {', '.join(MILESTONE_ORDER)}")
    return current


def toml_string(value):
    escaped = (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\r", "\\r")
        .replace("\t", "\\t")
    )
    return f'"{escaped}"'


def toml_array(values):
    return "[" + ", ".join(toml_string(value) for value in values) + "]"


def write_rows_toml(path, rows, current_milestone):
    lines = [
        "# Generated by ledger/generate.py from docs/ledger.md and",
        "# docs/design/18-sequencing.md. Do not edit by hand; regenerate.",
        "",
        "[meta]",
        f"current_milestone = {toml_string(current_milestone)}",
        *(f"{key} = {toml_string(value)}" for key, value in SOURCES.items()),
        "",
    ]
    for row in rows:
        lines.append("[[row]]")
        lines.append(f"id = {toml_string(row['id'])}")
        lines.append(f"slice = {row['slice']}")
        lines.append(f"slice_title = {toml_string(row['slice_title'])}")
        lines.append(f"title = {toml_string(row['title'])}")
        lines.append(f"milestone = {toml_string(row['milestone'])}")
        lines.append(f"rechecked_in = {toml_array(row['rechecked_in'])}")
        lines.append(f"kinds = {toml_array(row['kinds'])}")
        lines.append(f"notes = {toml_array(row['notes'])}")
        if "waiver" in row:
            lines.append("[row.waiver]")
            lines.append(f"decision = {toml_string(row['waiver']['decision'])}")
            lines.append(f"reason = {toml_string(row['waiver']['reason'])}")
        lines.append("")
    Path(path).write_text("\n".join(lines), encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=None, help="repository root (default: parent of ledger/)")
    parser.add_argument("--ledger", default=None, help="path to docs/ledger.md")
    parser.add_argument("--sequencing", default=None, help="path to docs/design/18-sequencing.md")
    parser.add_argument("--output", default=None, help="path to write rows.toml")
    parser.add_argument(
        "--current-milestone", choices=MILESTONE_ORDER,
        help="current milestone recorded in [meta] (default: preserve the output file's value)",
    )
    args = parser.parse_args(argv)

    script_dir = Path(__file__).resolve().parent
    root = Path(args.root).resolve() if args.root else script_dir.parent
    ledger_path = Path(args.ledger) if args.ledger else root / SOURCES["source_ledger"]
    sequencing_path = (
        Path(args.sequencing) if args.sequencing else root / SOURCES["source_sequencing"]
    )
    output_path = Path(args.output) if args.output else root / "ledger" / "rows.toml"
    current = args.current_milestone
    if current is None:
        try:
            current = current_milestone(read_map(output_path))
        except (OSError, ValueError) as exc:
            parser.error(f"{output_path}: {exc}; pass --current-milestone explicitly")

    rows = expected_rows(ledger_path, sequencing_path)
    write_rows_toml(output_path, rows, current)
    print(f"wrote {len(rows)} rows to {output_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
