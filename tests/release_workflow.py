"""Offline release contract: python3 -B tests/release_workflow.py"""

import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import notices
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


class ThirdPartyNotices(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.crate = self.root / "crate"
        self.crate.mkdir()
        self.package = {
            "name": "first", "version": "1.2.3", "license": "MIT", "license_file": None,
            "source": "registry+https://github.com/rust-lang/crates.io-index",
            "manifest_path": str(self.crate / "Cargo.toml"),
        }

    def test_verbatim_deduplicated_notices_without_build_paths(self):
        text = b"Copyright One and Two\r\nPermission and disclaimer. \r\n"
        (self.crate / "license-mit").write_bytes(text)
        (self.crate / "NOTICE.md").write_bytes(b"Attribution")
        (self.crate / "src").mkdir()
        (self.crate / "src/LICENSE.other").write_bytes(b"Bundled terms")
        (self.crate / "src/lib.rs").write_bytes(
            b"// Copyright Three\n// SPDX-License-Identifier: ISC\nfn private() {}"
        )
        second = self.root / "second"
        second.mkdir()
        (second / "terms").write_bytes(text)
        packages = [self.package, dict(
            self.package, name="second", license=None,
            manifest_path=str(second / "Cargo.toml"), license_file="terms",
        )]
        result = notices.render(packages)
        self.assertEqual(result, notices.render(packages[::-1]))
        self.assertEqual(result.count(text), 1)
        for entry in [b"first 1.2.3", b"second 1.2.3", b"Attribution", b"Bundled terms",
                      b"Copyright Three", b"SPDX-License-Identifier: ISC"]:
            self.assertIn(entry, result)
        self.assertNotIn(str(self.root).encode(), result)
        self.assertNotIn(b"fn private", result)

    def test_missing_license_and_changed_secondary_notice_stop_packaging(self):
        target = TARGETS[0]
        (self.crate / "NOTICE").write_bytes(b"Attribution")
        with patch.object(notices, "locked_packages", return_value=[self.package]):
            with self.assertRaisesRegex(ValueError, "first 1.2.3"):
                release.build_archive(self.root, TAG, target)
            (self.crate / "LICENSE").write_bytes(b" \n")
            with self.assertRaisesRegex(ValueError, "first 1.2.3"):
                release.build_archive(self.root, TAG, target)
            (self.crate / "LICENSE").write_bytes(b"Copyright and terms")
            approved = hashlib.sha256(notices.render([self.package])).hexdigest()
            (self.crate / "NOTICE").unlink()
            with patch.dict(notices.REVIEWED, {target: approved}):
                with self.assertRaisesRegex(ValueError, "review"):
                    release.build_archive(self.root, TAG, target)
        self.assertFalse((self.root / "dist" / release.archive_name(TAG, target)).exists())

    def test_declared_license_must_be_present_inside_the_crate(self):
        (self.root / "private").write_text("not a license")
        (self.crate / "LICENSE").write_bytes(b"Other license")
        for name in ["missing", "../private", str(self.root / "private")]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                notices.render([dict(self.package, license_file=name)])

    @unittest.skipUnless(os.environ.get("RELEASE_TEST_LOCKED_NOTICES"), "requires Cargo crate sources")
    def test_locked_crate_notices_for_each_release_target(self):
        root = Path(__file__).resolve().parents[1]
        for target in TARGETS:
            with self.subTest(target=target):
                packages = notices.locked_packages(root, target)
                result = notices.render(packages)
                self.assertEqual(hashlib.sha256(result).hexdigest(), notices.REVIEWED[target])
                sources = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
                platform_notice = {
                    "darwin": ("security-framework", "THIRD_PARTY"),
                    "gnu": ("linux-raw-sys", "COPYRIGHT"),
                    "msvc": ("windows-sys", "license-mit"),
                }[target.split("-")[-1]]
                for name, path in [
                    platform_notice, ("subtle", "LICENSE"), ("tokio", "LICENSE"), ("aws-lc-rs", "LICENSE"),
                    ("aws-lc-sys", "LICENSE"), ("aws-lc-sys", "aws-lc/third_party/fiat/LICENSE"),
                    ("matchit", "LICENSE.httprouter"), ("tracing-core", "src/spin/LICENSE"),
                    ("cfg_aliases", "NOTICES.md"), ("atomic-waker", "LICENSE-THIRD-PARTY"),
                ]:
                    self.assertTrue((sources[name] / path).read_bytes() in result, f"{name}: {path}")
                for attribution in [
                    "Copyright 2018 Trent Clarke.", "Joshua E. Hill", "Dmitry Vyukov",
                    "Copyright © 2005-2020 Rich Felker", "Rafael Fernández López",
                ]:
                    self.assertTrue(attribution.encode() in result, attribution)
                self.assertEqual(result.count(b"AWS Libcrypto (AWS-LC)"), 1)
                self.assertNotIn(release.BINARY, sources)
                self.assertFalse(str(sources["tokio"].parent).encode() in result)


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

    @unittest.skipUnless(sys.platform == "linux", "publish uses Bash and GNU sha256sum on Linux")
    def test_publish_checks_full_tag_ref_and_rejects_moved_tags_or_existing_releases(self):
        root = Path(__file__).resolve().parents[1]
        workflow = (root / ".github/workflows/release.yml").read_text()
        publish = workflow.split("\n  publish:\n", 1)[1].split("        run: |\n", 1)[1]
        mock_gh = r"""
            gh() {
                printf '%s\n' "$@" >> calls
                case "$1 $2" in
                    "api "*) echo "$REMOTE_COMMIT" ;;
                    "release view") [[ "$EXISTS" == yes ]] ;;
                    "release create") return 0 ;;
                    *) return 2 ;;
                esac
            }
        """
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        dist = Path(temp.name)
        archives = [release.archive_name(TAG, target) for target in TARGETS]
        for name in archives:
            (dist / name).touch()
        release.checksums(dist, TAG)

        repo = "owner/repo"
        commit = "a" * 40
        lookup = ["api", f"repos/{repo}/commits/refs/tags/{TAG}", "--jq", ".sha"]
        view = ["release", "view", TAG]
        create = [
            "release", "create", TAG, "--verify-tag", "--title", TAG, "--notes",
            f"[Installation and verification](https://github.com/{repo}/blob/{TAG}/docs/releases.md)",
            "--generate-notes", "SHA256SUMS",
        ]
        for remote, exists, status, expected in [
            (commit, "no", 0, lookup + view + create),
            ("b" * 40, "no", 1, lookup),
            (commit, "yes", 1, lookup + view),
        ]:
            with self.subTest(remote=remote, exists=exists):
                calls = dist / "calls"
                calls.write_text("")
                result = subprocess.run(
                    ["bash", "-eo", "pipefail", "-c", mock_gh + publish], cwd=dist,
                    capture_output=True, text=True, env={
                        "GH_REPO": repo, "COMMIT": commit, "GITHUB_REF_NAME": TAG,
                        "GITHUB_REF": f"refs/tags/{TAG}", "GITHUB_SERVER_URL": "https://github.com",
                        "REMOTE_COMMIT": remote, "EXISTS": exists,
                    },
                )
                args = calls.read_text().splitlines()
                self.assertEqual(args[:len(expected)], expected)
                self.assertCountEqual(args[len(expected):], archives if status == 0 else [])
                self.assertEqual(result.returncode, status, result.stderr)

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
            notice = b"Copyright and redistribution terms for " + target.encode()
            with patch.object(notices, "reviewed", return_value=notice) as generate:
                archive = release.build_archive(root, TAG, target)
                generate.assert_called_once_with(root, target)
            ext = "zip" if windows else "tar.gz"
            self.assertEqual(archive.name, f"intervals-icu-mcp-{TAG}-{target}.{ext}")
            members = [exe, "README.md", "docs/releases.md", "THIRD-PARTY-NOTICES.txt"]
            if windows:
                with zipfile.ZipFile(archive) as package:
                    self.assertCountEqual(package.namelist(), members)
                    self.assertEqual(package.read(exe), source.read_bytes())
                    self.assertEqual(package.read("THIRD-PARTY-NOTICES.txt"), notice)
            else:
                with tarfile.open(archive, "r:gz") as package:
                    self.assertCountEqual(package.getnames(), members)
                    if os.name == "posix":
                        self.assertTrue(package.getmember(exe).mode & 0o111)
                    self.assertEqual(package.extractfile(exe).read(), source.read_bytes())
                    self.assertEqual(package.extractfile("THIRD-PARTY-NOTICES.txt").read(), notice)
                    self.assertFalse(any(m.uname or m.gname for m in package.getmembers()))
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
