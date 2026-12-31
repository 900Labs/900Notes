"""Rehearse the real desktop updater on fresh GitHub-hosted x64 runners."""
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

WINDOWS = sys.platform == "win32"
BUNDLE = "nsis" if WINDOWS else "appimage"
PLATFORM = "windows-x86_64" if WINDOWS else "linux-x86_64"
BASELINE = "1.6.1"  # Test client from the same commit, never a published build.
RELEASE = Path("src-tauri/target/release")


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def wait_for(description, probe, seconds=100):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = probe()
        if value:
            return value
        time.sleep(1)
    raise TimeoutError(description)


def digest(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def expected_digest(package, work):
    if not WINDOWS:
        return digest(package)
    # Tauri stamps the bundle type into the packaged binary. Compare the
    # installed app with NSIS's payload, not the pre-packaging Cargo output.
    unpacked = work / "unpacked"
    subprocess.run(["7z", "x", "-y", "-o" + str(unpacked), package], check=True)
    binaries = list(unpacked.rglob("notes.exe"))
    require(len(binaries) == 1, "Expected exactly one notes.exe in the NSIS installer")
    expected = digest(binaries[0])
    print("NSIS payload SHA-256", expected, "Cargo SHA-256", digest(RELEASE / "notes.exe"))
    return expected


def build(cli, work, version, **config):
    overlay = work / "overlay.json"
    overlay.write_text(json.dumps({"version": version, "bundle": {"createUpdaterArtifacts": False},
                                   **config}), encoding="utf-8")
    subprocess.run([*cli, "build", "--ci", "--bundles", BUNDLE, "--config", overlay], check=True)
    suffix = "x64-setup.exe" if WINDOWS else "amd64.AppImage"
    package = RELEASE / "bundle" / BUNDLE / f"900Notes_{version}_{suffix}"
    return Path(shutil.copy2(package, work))


def sign(cli, work, package):
    key = work / "stage.key"
    try:
        # Keep key generation output out of the logs and private key material out of child builds.
        subprocess.run([*cli, "signer", "generate", "--ci", "-w", key, "-p", ""],
                       capture_output=True, check=True)
        subprocess.run([*cli, "signer", "sign", "-f", key, "-p", "", package],
                       capture_output=True, check=True)
        return Path(str(key) + ".pub").read_text().strip(), Path(str(package) + ".sig").read_text().strip()
    finally:
        key.unlink(missing_ok=True)


class Feed(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/latest.json":
            self.server.checks += 1
            body = json.dumps(self.server.manifest).encode()
            mime = "application/json"
        elif self.path == "/payload":
            self.server.downloads += 1
            body = self.server.package.read_bytes()
            if self.server.downloads == 1:
                body = body[:-1] + bytes([body[-1] ^ 1])
            mime = "application/octet-stream"
        else:
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def powershell(script, executable):
    return subprocess.check_output(
        ["pwsh", "-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; " + script],
        text=True, env={**os.environ, "TEST_EXE": str(executable)}, timeout=30).strip()


def window(executable):
    if WINDOWS:
        return powershell(
            "Get-Process -Name notes -ErrorAction SilentlyContinue | "
            "Where-Object { $_.Path -eq $env:TEST_EXE -and $_.MainWindowTitle -eq '900Notes' } | "
            "Select-Object -ExpandProperty Id; exit 0", executable)
    result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^900Notes",
                             "getwindowpid", "%@"], capture_output=True, text=True)
    for pid in result.stdout.split():
        try:
            env = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
            if b"APPIMAGE=" + os.fsencode(executable) in env:
                return pid
        except (FileNotFoundError, ProcessLookupError):
            pass
    return None


def close_window(executable, pid):
    require(pid.isdecimal() and window(executable) == pid, "Expected the same app window")
    if WINDOWS:
        # NSIS launched the new process. Hold its handle before requesting a
        # normal close so the exit code remains available after the window goes away.
        import ctypes
        from ctypes import wintypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = wintypes.HANDLE
        access = 0x00100000 | 0x1000  # SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION
        handle = wintypes.HANDLE(kernel.OpenProcess(access, False, int(pid)))
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            powershell(f"$p=Get-Process -Id {pid}; if ($p.Path -ne $env:TEST_EXE -or "
                       "!$p.CloseMainWindow()) { throw 'Could not request normal close' }", executable)
            require(kernel.WaitForSingleObject(handle, 30000) == 0, "Timed out waiting for Windows exit")
            code = wintypes.DWORD()
            if not kernel.GetExitCodeProcess(handle, ctypes.byref(code)):
                raise ctypes.WinError(ctypes.get_last_error())
            print(f"Windows PID {pid} exited with code {code.value}")
            require(code.value == 0, "Unexpected exit code after normal close")
        finally:
            kernel.CloseHandle(handle)
    else:
        subprocess.run(["wmctrl", "-c", "900Notes"], check=True)
        wait_for("AppImage exit", lambda: not Path(f"/proc/{pid}/exe").exists(), 30)


def fixture(action, db, snapshot):
    subprocess.run([sys.executable, "scripts/windows-upgrade-fixture.py", action, db, snapshot], check=True)


def marker(db):
    if db.exists():
        with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as conn:
            try:
                row = conn.execute("SELECT value FROM settings WHERE key='test.update'").fetchone()
            except sqlite3.OperationalError as error:
                if str(error) in ("no such table: settings", "database is locked"):
                    return None
                raise
            if row:
                require(not row[0].startswith("failed:"), row[0])
                return row[0]
    return None


def request_update(db, phase):
    with sqlite3.connect(db.as_uri() + "?mode=rw", uri=True) as conn:
        conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('test.phase', ?)", (phase,))


def rehearse(server, work, client, expected, version):
    env = os.environ.copy()
    if WINDOWS:
        data = Path(env["APPDATA"])
        executable = work / "installed" / "notes.exe"
        require(not (data / "com.ninelabs.notes").exists(), "Expected an empty runner profile")
        subprocess.run([client, "/S", "/D=" + str(executable.parent)], check=True, timeout=100)
    else:
        # This directory is also inside the fixture's allowed temporary root.
        data = Path(tempfile.mkdtemp(prefix="notes-appimage-"))
        env["XDG_DATA_HOME"] = str(data)
        executable = client
        require(os.access("/dev/fuse", os.R_OK | os.W_OK), "Native AppImage mount requires FUSE")
    db = data / "com.ninelabs.notes" / "900notes.db"
    snapshot = work / "before.json"
    original = digest(executable)
    require(original != expected, "Expected a distinct client")
    first = subprocess.Popen([executable], env=env)
    pid = wait_for("client window", lambda: window(executable))
    if not WINDOWS:
        previous_binary = digest(Path(f"/proc/{pid}/exe"))
    require(wait_for("client version", lambda: marker(db)) == BASELINE, "Unexpected client version")
    fixture("seed", db, snapshot)
    print(f"Client {BASELINE} running at PID {pid}, SHA-256 {original}")
    request_update(db, "corrupt")
    wait_for("tamper rejection", lambda: marker(db) == "signature rejected")
    require(server.downloads == 1 and window(executable) == pid and digest(executable) == original,
            "The modified package changed the client")
    fixture("check", db, snapshot)
    print("Modified payload rejected by signature verification, original client still running")
    request_update(db, "valid")
    wait_for("signed download", lambda: marker(db) and server.downloads == 2)
    first.wait(timeout=120)

    def relaunched():
        running = window(executable)
        if running and running != pid and executable.exists() and digest(executable) == expected:
            return running

    try:
        new_pid = wait_for("automatic relaunch with the signed candidate", relaunched)
    except TimeoutError:
        print("Expected SHA-256", expected, "found", digest(executable) if executable.exists() else "missing")
        if WINDOWS:
            print(powershell("Get-Process -Name notes -ErrorAction SilentlyContinue | "
                             "Select-Object Id,Path,MainWindowTitle | Out-String; exit 0", executable))
        raise
    require(server.checks >= 4 and server.downloads == 2, "Unexpected update traffic")
    if WINDOWS:
        actual = powershell("(Get-Item -LiteralPath $env:TEST_EXE).VersionInfo.ProductVersion", executable)
        require(actual in (version, version + ".0"), f"Unexpected Windows version {actual}")
    else:
        running_binary = digest(Path(f"/proc/{new_pid}/exe"))
        require(running_binary != previous_binary, "AppImage still running the old binary")
        subprocess.run([server.package, "--appimage-extract", "usr/bin/*"], cwd=work, check=True)
        require(any(f.is_file() and digest(f) == running_binary
                    for f in (work / "squashfs-root/usr/bin").iterdir()), "Unexpected running binary")
    print(f"Verified {version} automatic relaunch at PID {new_pid}, SHA-256 {expected}")
    server.shutdown()
    for launch in range(2):
        if launch:
            second = subprocess.Popen([executable], env=env)
            new_pid = wait_for("second launch", lambda: window(executable))
        time.sleep(4)
        fixture("check", db, snapshot)
        close_window(executable, new_pid)
        if launch:
            second.wait(timeout=30)
        fixture("check", db, snapshot)
    print("Both launches preserved the workspace, two notes and both attachment hashes")


def main():
    require(os.getenv("GITHUB_ACTIONS") == "true" and os.getenv("RUNNER_ENVIRONMENT") == "github-hosted"
            and sys.platform in ("win32", "linux") and os.getenv("RUNNER_ARCH") == "X64",
            "Use a fresh GitHub-hosted x64 Windows or Linux runner")
    require(not any(k.startswith("TAURI_SIGNING_") for k in os.environ), "Use disposable keys only")
    temp = Path(os.environ["RUNNER_TEMP"])
    cli = ["node", temp / "cli/node_modules/@tauri-apps/cli/tauri.js"]
    version = json.loads(Path("package.json").read_text())["version"]
    with tempfile.TemporaryDirectory(dir=temp, ignore_cleanup_errors=True) as folder, \
            ThreadingHTTPServer(("127.0.0.1", 0), Feed) as server:
        work = Path(folder)
        url = f"http://127.0.0.1:{server.server_port}"
        server.package = build(cli, work, version)
        expected = expected_digest(server.package, work)
        pubkey, signature = sign(cli, work, server.package)
        server.checks = server.downloads = 0
        server.manifest = {"version": version, "notes": "Disposable staging update",
                           "platforms": {PLATFORM: {"url": url + "/payload", "signature": signature}}}
        entry = Path("src/main.ts")
        original = entry.read_bytes()
        try:
            entry.write_bytes(original + b"\n" + Path("scripts/signed-update-client.ts").read_bytes())
            client = build(cli, work, BASELINE, plugins={"updater": {
                "endpoints": [url + "/latest.json"], "pubkey": pubkey,
                "dangerousInsecureTransportProtocol": True,
            }})
        finally:
            entry.write_bytes(original)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            rehearse(server, work, client, expected, version)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
