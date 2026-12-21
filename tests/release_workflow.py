"""Offline release contract: python3 -B tests/release_workflow.py"""

import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import release


TAG = "v0.2.0"
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
    "aarch64-pc-windows-msvc",
    "x86_64-pc-windows-msvc",
)


class ReleaseWorkflow(unittest.TestCase):
    def test_only_exact_manifest_tags_or_manual_branches(self):
        self.assertEqual(release.release_tag("0.2.0", "push", "refs/tags/v0.2.0"), TAG)
        self.assertEqual(
            release.release_tag("0.2.0", "workflow_dispatch", "refs/heads/try/release"), TAG
        )
        for event, ref in [
            ("push", "refs/heads/v0.2.0"),
            ("push", "refs/tags/v0.2.1"),
            ("push", "refs/tags/v0.2.0\nother=value"),
            ("workflow_dispatch", "refs/tags/v0.2.0"),
            ("pull_request", "refs/tags/v0.2.0"),
        ]:
            with self.subTest(event=event, ref=ref), self.assertRaises(ValueError):
                release.release_tag("0.2.0", event, ref)
        for version in ["1.2", "01.2.3", "1.2.3-beta", "1.0.0+build", "1.2.3/extra"]:
            with self.subTest(version=version), self.assertRaises(ValueError):
                release.release_tag(version, "push", f"refs/tags/v{version}")

    def test_stdio_smoke_requires_the_expected_server_and_catalog(self):
        required = {
            "search_operations", "describe_operation", "describe_schema", "read_operation",
            "write_operation", "get_athlete", "list_activities", "get_activity",
            "list_wellness", "list_events", "training_summary",
        }

        def server(rpc="2.0", version="0.2.0", names=required):
            info = {"name": "intervals-icu-mcp", "version": version}
            tools = [{"name": name} for name in sorted(names)]
            replies = [
                {"jsonrpc": rpc, "id": 1, "result": {"serverInfo": info}},
                {"jsonrpc": rpc, "id": 2, "result": {"tools": tools}},
            ]
            return SimpleNamespace(
                stdin=StringIO(), stdout=StringIO("\n".join(map(json.dumps, replies)))
            )

        good = server()
        release.smoke_stdio(good, "0.2.0")
        requests = map(json.loads, good.stdin.getvalue().splitlines())
        self.assertEqual(
            [request["method"] for request in requests],
            ["initialize", "notifications/initialized", "tools/list"],
        )
        release.smoke_stdio(server(names=required | {"future_tool"}), "0.2.0")
        for bad in [
            server(rpc="1.0"), server(version="0.1.0"), server(names={"search_operations"}),
        ]:
            with self.assertRaises(ValueError):
                release.smoke_stdio(bad, "0.2.0")
        for missing in sorted(required):
            names = (required - {missing}) | {missing + "_replacement"}
            with self.subTest(missing=missing), self.assertRaisesRegex(ValueError, missing):
                release.smoke_stdio(server(names=names), "0.2.0")

    def test_release_contains_six_distinct_extractable_packages_and_exact_checksums(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name) / "workspace with spaces"
        (root / "docs").mkdir(parents=True)
        (root / "README.md").write_text("Usage")
        (root / "docs/releases.md").write_text("Installation")
        expected = []
        for target in TARGETS:
            windows = target.endswith("windows-msvc")
            exe = "intervals-icu-mcp.exe" if windows else "intervals-icu-mcp"
            source = root / "target" / target / "release" / exe
            source.parent.mkdir(parents=True)
            source.write_bytes(b"\x00" + target.encode())
            if not windows and os.name == "posix":
                source.chmod(0o755)
            source.with_suffix(".pdb").write_bytes(b"not for release")
            archive = release.build_archive(root, TAG, target)
            ext = "zip" if windows else "tar.gz"
            self.assertEqual(archive.name, f"intervals-icu-mcp-{TAG}-{target}.{ext}")
            members = [exe, "README.md", "docs/releases.md"]
            if windows:
                with zipfile.ZipFile(archive) as package:
                    self.assertCountEqual(package.namelist(), members)
                    self.assertEqual(package.read(exe), source.read_bytes())
            else:
                with tarfile.open(archive, "r:gz") as package:
                    self.assertCountEqual(package.getnames(), members)
                    if os.name == "posix":
                        self.assertTrue(package.getmember(exe).mode & 0o111)
                    self.assertEqual(package.extractfile(exe).read(), source.read_bytes())
            digest = hashlib.sha256(archive.read_bytes()).hexdigest()
            expected.append(f"{digest}  {archive.name}\n")

        dist = root / "dist"
        extra = dist / "other.zip"
        extra.touch()
        with self.assertRaises(ValueError):
            release.checksums(dist, TAG)
        extra.unlink()
        release.checksums(dist, TAG)
        manifest = dist / "SHA256SUMS"
        self.assertCountEqual(manifest.read_text().splitlines(keepends=True), expected)
        manifest.unlink()
        archive.unlink()
        with self.assertRaises(ValueError):
            release.checksums(dist, TAG)


if __name__ == "__main__":
    unittest.main()
