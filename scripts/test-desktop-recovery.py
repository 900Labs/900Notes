"""Drive actual backup, encrypted exit and interrupted-session recovery on fresh hosted runners."""
from contextlib import closing, contextmanager
import hashlib
import os
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def build_driver():
    # Build only after the normal packages have been built and uploaded.
    entry = Path("src/main.ts")
    original = entry.read_bytes()
    try:
        driver = Path("scripts/recovery-client.ts").read_text(encoding="utf-8")
        entry.write_text(driver.replace("__STAGE_KEY__", secrets.token_urlsafe(24)), encoding="utf-8")
        subprocess.run(["cargo", "tauri", "build", "--no-bundle", "--ci",
                        "--config", "src-tauri/tauri.unsigned.conf.json"], check=True)
    finally:
        entry.write_bytes(original)


@contextmanager
def launch():
    child = subprocess.Popen([Path("src-tauri/target/release") / ("notes.exe" if os.name == "nt" else "notes")])
    try:
        yield child
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=15)


def read(db, key):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        row = conn.execute("SELECT value FROM settings WHERE key=?", ("test." + key,)).fetchone()
        return row[0] if row else None


def signal(db, phase, **values):
    with closing(sqlite3.connect(db.as_uri() + "?mode=rw", uri=True)) as conn, conn:
        for key, value in dict(values, phase=phase).items():
            conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", ("test." + key, value))


def wait_stage(child, db, expected, interrupted_file=None):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        # Keep the interrupted database and journal untouched while the app copies them.
        if db.exists() and (interrupted_file is None or not os.path.samestat(db.stat(), interrupted_file)):
            try:
                value = read(db, "stage")
            except sqlite3.OperationalError as error:
                if str(error) not in ("no such table: settings", "database is locked", "unable to open database file"):
                    raise
            else:
                if value == expected:
                    print("Verified stage", value)
                    return
                if value and value.startswith("failed:"):
                    raise RuntimeError(value)
        require(child.poll() is None, f"Unexpected exit waiting for {expected}: {child.returncode}")
        time.sleep(0.5)
    raise TimeoutError(expected)


def clean_exit(child, db, phase):
    signal(db, phase)
    require(child.wait(timeout=60) == 0, "Failed clean exit")
    require(all(not Path(str(db) + suffix).exists() for suffix in ("", "-wal", "-shm", "-journal")),
            "Live plaintext database or journal left after clean exit")
    require(all(Path(str(db) + suffix).is_file() for suffix in (".enc", ".meta")), "Missing encrypted files")
    print("Clean exit removed the live plaintext and retained the encrypted snapshot")


def fixture(action, db, work):
    subprocess.run([sys.executable, "scripts/windows-upgrade-fixture.py", action, db, work / "fixture.json"], check=True)


def preserve_check(db, work, interrupted):
    folder = Path(read(db, "recoveryPath")).resolve()
    require(folder.parent == db.parent.resolve() and folder.name.startswith("900notes-recovery-"),
            "Unexpected preservation path")
    # Open a copy so SQLite cannot change the preserved WAL while proving the last edit is readable.
    for name, digest in interrupted.items():
        saved = folder / name
        require(hashlib.sha256(saved.read_bytes()).digest() == digest, f"Preserved bytes differ for {name}")
        if name in (db.name, db.name + "-wal"):
            shutil.copyfile(saved, work / name)
    with closing(sqlite3.connect((work / db.name).as_uri() + "?mode=rw", uri=True)) as conn:
        require(conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "Interrupted copy failed integrity")
        require(conn.execute("SELECT count(*) FROM pages WHERE title='Interrupted edit'").fetchone() == (1,),
                "Interrupted edit was not readable from preserved data")
    print("Verified preserved file hashes and read the interrupted edit from a separate SQLite copy")


def run(db, work):
    require(not db.parent.exists(), "Use a fresh disposable workspace")
    with launch() as child:
        wait_stage(child, db, "ready")
        fixture("seed", db, work)
        signal(db, "seeded")
        wait_stage(child, db, "exported")
        files = {}
        for key in ("plain", "encrypted"):
            backup = work / (key + ".backup")
            backup.write_text(read(db, key), encoding="utf-8")
            files[key + "File"] = backup.read_text(encoding="utf-8")
        signal(db, "saved", **files)
        wait_stage(child, db, "backed-up")
        fixture("check", db, work)
        print("JSON and encrypted file restores matched. Invalid backups and wrong passphrase rejected.")
        clean_exit(child, db, "close-backup")

    with launch() as child:
        wait_stage(child, db, "interrupted")
        fixture("check", db, work)
        child.kill()
        child.wait(timeout=15)
    interrupted_file = db.stat()
    interrupted = {f.name: hashlib.sha256(f.read_bytes()).digest() for f in db.parent.glob(db.name + "*")
                   if f.is_file() and f.name.endswith((".db", "-wal", "-shm", "-journal", ".enc", ".meta", ".integrity"))}
    require({db.name, db.name + ".enc", db.name + ".meta"} <= interrupted.keys(), "Missing interruption inputs")

    with launch() as child:
        wait_stage(child, db, "recovered", interrupted_file)
        fixture("check", db, work)
        preserve_check(db, work, interrupted)
        clean_exit(child, db, "close-recovery")

    with launch() as child:
        wait_stage(child, db, "reopened")
        fixture("check", db, work)
        clean_exit(child, db, "finish")


def main():
    require(os.getenv("GITHUB_ACTIONS") == "true" and os.getenv("RUNNER_ENVIRONMENT") == "github-hosted",
            "Use disposable GitHub-hosted runners only")
    with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as folder, tempfile.TemporaryDirectory() as data:
        if sys.platform == "win32":
            root = Path(os.environ["APPDATA"])
        elif sys.platform == "darwin":
            root = Path.home() / "Library/Application Support"
        elif sys.platform == "linux":
            root = Path(data)
            os.environ["XDG_DATA_HOME"] = data
        else:
            raise RuntimeError("Unsupported runner")
        build_driver()
        run(root / "com.ninelabs.notes" / "900notes.db", Path(folder))


if __name__ == "__main__":
    main()
