"""Helpers for .github/workflows/release.yml. Python 3.11+ stdlib and Cargo."""

import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import threading
import tomllib
import zipfile

import notices

BINARY = "intervals-icu-mcp"
REQUIRED_TOOLS = {
    "describe_operation",
    "describe_schema",
    "get_activity",
    "get_athlete",
    "list_activities",
    "list_events",
    "list_wellness",
    "read_operation",
    "search_operations",
    "training_summary",
    "write_operation",
}


def release_tag(version: str, event: str, ref: str) -> str:
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError("expected a stable X.Y.Z package version")
    tag = f"v{version}"
    if event == "push" and ref == f"refs/tags/{tag}":
        return tag
    if event == "workflow_dispatch" and ref.startswith("refs/heads/"):
        return tag
    raise ValueError(f"expected new tag {tag} or a manual branch build")


def archive_name(tag: str, target: str) -> str:
    extension = "zip" if target.endswith("-windows-msvc") else "tar.gz"
    return f"{BINARY}-{tag}-{target}.{extension}"


def build_archive(root: Path, tag: str, target: str) -> Path:
    notice_name = "THIRD-PARTY-NOTICES.txt"
    notice = notices.reviewed(root, target)
    archive = root / "dist" / archive_name(tag, target)
    archive.parent.mkdir(exist_ok=True)
    windows = archive.suffix == ".zip"
    exe = BINARY + (".exe" if windows else "")
    files = {
        exe: root / "target" / target / "release" / exe,
        "README.md": root / "README.md",
        "docs/releases.md": root / "docs/releases.md",
    }
    if windows:
        with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as package:
            for name, source in files.items():
                package.write(source, name)
            package.writestr(notice_name, notice)
    else:
        with tarfile.open(archive, "x:gz") as package:
            for name, source in files.items():
                info = package.gettarinfo(source, name)
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                with source.open("rb") as stream:
                    package.addfile(info, stream)
            info = tarfile.TarInfo(notice_name)
            info.size = len(notice)
            package.addfile(info, BytesIO(notice))
    return archive


def smoke_archive(archive: Path, tag: str) -> None:
    # Run only our locally built archive, never a downloaded artifact.
    with tempfile.TemporaryDirectory() as directory:
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as package:
                package.extractall(directory)
            exe = Path(directory) / f"{BINARY}.exe"
        else:
            with tarfile.open(archive) as package:
                package.extractall(directory, filter="data")
            exe = Path(directory) / BINARY
        version = tag.removeprefix("v")
        env = {"SystemRoot": os.environ["SystemRoot"]} if os.name == "nt" else {}

        def output(flag):
            return subprocess.check_output(
                [exe, flag], cwd=directory, env=env, encoding="utf-8", timeout=30
            ).strip()

        if output("--version") != f"{BINARY} {version}":
            raise ValueError("unexpected --version output")
        if "--transport" not in output("--help"):
            raise ValueError("unexpected --help output")
        with subprocess.Popen(
            [exe], cwd=directory, env=env, encoding="utf-8",
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        ) as server:
            timer = threading.Timer(30, server.kill)
            timer.start()
            try:
                smoke_stdio(server, version)
                server.stdin.close()
                if server.wait() != 0:
                    raise ValueError("stdio server did not shut down cleanly")
            finally:
                timer.cancel()
                if server.poll() is None:
                    server.kill()


def smoke_stdio(server, version: str) -> None:
    def send(message):
        line = json.dumps({"jsonrpc": "2.0", **message})
        print(line, file=server.stdin, flush=True)

    def request(number, method, params):
        send({"id": number, "method": method, "params": params})
        reply = json.loads(server.stdout.readline())
        if reply.get("jsonrpc") != "2.0" or reply.get("id") != number or "result" not in reply:
            raise ValueError(f"unexpected {method} response")
        return reply["result"]

    init = request(1, "initialize", {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "release-smoke", "version": "1"},
    })
    info = init["serverInfo"]
    if info["name"] != BINARY or info["version"] != version:
        raise ValueError("wrong MCP server or version")
    send({"method": "notifications/initialized"})
    tools = request(2, "tools/list", {})["tools"]
    missing = REQUIRED_TOOLS - {tool["name"] for tool in tools}
    if missing:
        raise ValueError(f"missing MCP tools: {', '.join(sorted(missing))}")


def checksums(dist: Path, tag: str) -> None:
    expected = {
        archive_name(tag, f"{arch}-{platform}")
        for arch in ("aarch64", "x86_64")
        for platform in ("apple-darwin", "unknown-linux-gnu", "pc-windows-msvc")
    }
    if {path.name for path in dist.iterdir()} != expected:
        raise ValueError("expected exactly six release archives")
    with (dist / "SHA256SUMS").open("x", encoding="ascii", newline="\n") as manifest:
        for name in sorted(expected):
            with (dist / name).open("rb") as asset:
                digest = hashlib.file_digest(asset, "sha256").hexdigest()
            print(f"{digest}  {name}", file=manifest)


if __name__ == "__main__":
    (command,) = sys.argv[1:]
    if command == "tag":
        with Path("Cargo.toml").open("rb") as manifest:
            version = tomllib.load(manifest)["package"]["version"]
        print(release_tag(version, os.environ["GITHUB_EVENT_NAME"], os.environ["GITHUB_REF"]))
    elif command == "package":
        tag = os.environ["TAG"]
        smoke_archive(build_archive(Path.cwd(), tag, os.environ["TARGET"]), tag)
    elif command == "checksums":
        checksums(Path("dist"), os.environ["TAG"])
    else:
        sys.exit("usage: release.py tag|package|checksums")
