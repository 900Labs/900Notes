#!/usr/bin/env python3
"""Seed and verify a synthetic desktop workspace during disposable rehearsals.

Run after the app has created its workspace and is idle or has exited.
Usage: python scripts/windows-upgrade-fixture.py seed|check DB SNAPSHOT
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

STAMP = "2026-01-02T03:04:05Z"
PARENT = "91700000-0000-4000-8000-000000000001"
CHILD = "91700000-0000-4000-8000-000000000002"
IMAGE = "91700000-0000-4000-8000-000000000003"
BINARY = "91700000-0000-4000-8000-000000000004"
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==")
BIN = bytes(range(256)) + b"900Notes synthetic upgrade fixture\x00\xff"


def content(*nodes):
    return json.dumps({"type": "doc", "content": list(nodes)}, ensure_ascii=False, separators=(",", ":"))


def paragraph(text):
    return {"type": "paragraph", "content": [{"type": "text", "text": text}]}


PAGES = [
    (PARENT, None, "Upgrade parent åäö 日本語", content(
        {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Synthetic parent"}]},
        paragraph("Preserve café, Svenska åäö, 日本語 and العربية."),
        {"type": "image", "attrs": {"src": "", "alt": "fixture.png", "title": "", "attachmentId": IMAGE}},
    ), "📌", "#abcdef", STAMP, STAMP, None, 1, 7),
    (CHILD, PARENT, "Upgrade child 中文", content(
        paragraph("Child marker: naïve, Ελληνικά, 한국어 and 🧪."),
        {"type": "bullet_list", "content": [{"type": "list_item", "content": [paragraph("Nested rich text")]}]},
    ), "🧪", None, STAMP, STAMP, None, 0, 3),
]
ATTACHMENTS = [
    (IMAGE, PARENT, "fixture.png", "image/png", len(PNG), 1, PNG, STAMP),
    (BINARY, CHILD, "fixture.bin", "application/octet-stream", len(BIN), 0, BIN, STAMP),
]
PAGE_COLUMNS = ("id", "parent_id", "title", "content", "icon", "cover_color", "created_at", "updated_at", "deleted_at", "pinned", "sort_order")
ATT_COLUMNS = ("id", "page_id", "file_name", "mime_type", "file_size", "is_image", "data", "created_at")


def within(path, root):
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def allowed_seed(db, snapshot):
    temp = Path(tempfile.gettempdir()).resolve()
    runner_temp = Path(os.environ.get("RUNNER_TEMP", str(temp))).resolve()
    hosted = os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
    appdata = os.environ.get("APPDATA")
    if sys.platform == "darwin":
        appdata = Path.home() / "Library/Application Support"
    app_db = (Path(appdata) / "com.ninelabs.notes" / "900notes.db").resolve() if appdata else None
    if not (within(db, temp) or (hosted and app_db == db)):
        raise ValueError("Seed DB must be in the temporary directory or the exact hosted runner app-data path")
    if not within(snapshot, runner_temp if hosted else temp):
        raise ValueError("Snapshot must be in the temporary directory (RUNNER_TEMP on hosted CI)")
    if snapshot == db or snapshot.exists():
        raise ValueError("Snapshot must be a new file distinct from the database")


def registry(db):
    path = db.parent / "workspaces.json"
    if not path.is_file():
        raise ValueError("Missing workspace registry; launch and exit the released app first")
    data = json.loads(path.read_text(encoding="utf-8"))
    active = [w for w in data["workspaces"] if w["id"] == data["activeId"]]
    if len(active) != 1 or (path.parent / active[0]["dbPath"]).resolve() != db:
        raise ValueError("Active workspace does not uniquely reference the tested database")
    return data


def attachment_dict(row):
    result = dict(zip(ATT_COLUMNS, row))
    result["sha256"] = hashlib.sha256(result.pop("data")).hexdigest()
    return result


def expected():
    return {"pages": [dict(zip(PAGE_COLUMNS, row)) for row in PAGES],
            "attachments": [attachment_dict(row) for row in ATTACHMENTS]}


def inspect(conn, db):
    if conn.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        raise ValueError("SQLite integrity_check failed")
    if conn.execute("PRAGMA foreign_key_check").fetchall():
        raise ValueError("SQLite foreign_key_check failed")
    pages = conn.execute("SELECT " + ", ".join(PAGE_COLUMNS) + " FROM pages WHERE id IN (?, ?) ORDER BY id", (PARENT, CHILD)).fetchall()
    attachments = conn.execute("SELECT " + ", ".join(ATT_COLUMNS) + " FROM attachments WHERE page_id IN (?, ?) ORDER BY id", (PARENT, CHILD)).fetchall()
    actual = {"pages": [dict(zip(PAGE_COLUMNS, row)) for row in pages],
              "attachments": [attachment_dict(row) for row in attachments]}
    if actual != expected():
        raise ValueError("Fixture pages, hierarchy, metadata, attachments or hashes differ from known values")
    return {"fixture": actual, "registry": registry(db)}


def main():
    if len(sys.argv) != 4 or sys.argv[1] not in ("seed", "check"):
        raise ValueError(__doc__)
    action = sys.argv[1]
    db = Path(sys.argv[2]).resolve()
    snapshot = Path(sys.argv[3]).resolve()
    if not db.is_file():
        raise ValueError("Database must already exist")
    if action == "seed":
        allowed_seed(db, snapshot)
        registry(db)
    # mode=rw prevents SQLite from silently creating an empty database.
    conn = sqlite3.connect(db.as_uri() + "?mode=rw", uri=True)
    try:
        conn.execute("PRAGMA foreign_keys=ON")
        if action == "seed":
            if conn.execute("SELECT count(*) FROM pages").fetchone()[0] or conn.execute("SELECT count(*) FROM attachments").fetchone()[0]:
                raise ValueError("Refusing to seed a nonempty workspace")
            with conn:
                conn.executemany("INSERT INTO pages (" + ", ".join(PAGE_COLUMNS) + ") VALUES (" + ", ".join("?" for _ in PAGE_COLUMNS) + ")", PAGES)
                conn.executemany("INSERT INTO attachments (" + ", ".join(ATT_COLUMNS) + ") VALUES (" + ", ".join("?" for _ in ATT_COLUMNS) + ")", ATTACHMENTS)
                result = inspect(conn, db)
                with snapshot.open("x", encoding="utf-8") as out:
                    json.dump(result, out, ensure_ascii=False, indent=2)
                    out.write("\n")
        else:
            if not snapshot.is_file():
                raise ValueError("Saved snapshot must already exist")
            result = inspect(conn, db)
            if result != json.loads(snapshot.read_text(encoding="utf-8")):
                raise ValueError("Fixture or workspace registry differs from the saved snapshot")
        print(f"{action}: synthetic pages, attachments, integrity and active workspace verified")
    finally:
        conn.close()


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, sqlite3.Error) as error:
        print(f"fixture failed: {error}", file=sys.stderr)
        sys.exit(1)
