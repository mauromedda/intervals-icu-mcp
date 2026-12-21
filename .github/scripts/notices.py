"""Generate third-party notices from the same locked crates used by the native build."""

from collections import defaultdict
from collections.abc import Iterator
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

# A missing secondary license or an unreviewed new dependency must also stop release.
# See docs/releases.md for the review procedure; do not auto-update these hashes.
REVIEWED = {
    "aarch64-apple-darwin": "fdbc958852a5d03557aebd685a04fd4ed809faa164503bac31f041833785c5e6",
    "x86_64-apple-darwin": "24bf235265d40eed5b919d4bd79df96ba817a555d01ec5d7aa0025973ae958e5",
    "aarch64-unknown-linux-gnu": "6d07411bbf85e710cd3cde79ac0161db7c90c0d8feda847b560e13316f4b7a39",
    "x86_64-unknown-linux-gnu": "6d07411bbf85e710cd3cde79ac0161db7c90c0d8feda847b560e13316f4b7a39",
    "aarch64-pc-windows-msvc": "1ac2341996ab10b49cb2223b2e94327e57ee5327ab19805203b318b7607eea7c",
    "x86_64-pc-windows-msvc": "4a264446c353edc7998cfd490e0af7770080e13c10208b6712fba081affc0121",
}

LICENSE = re.compile(r"(?:(?:un)?licen[cs]e|copying)(?:[-_.]|$)", re.I)
ATTRIBUTION = re.compile(r"(?:notices?|copyright|third[-_]party|authors|patents|attributions?)(?:[-_.]|$)", re.I)

# Some notices exist only in source comments (e.g. aws-lc-rs ISC copyrights,
# Jitter Entropy BSD terms, futures-channel's queue and tracing-subscriber's musl code).
COMMENT = re.compile(
    rb"(?:^[ \t]*//(?:[ \t][^\n]*)?\r?(?:\n|$))+"  # contiguous // lines, not Rust docs
    rb"|^[ \t]*/\*.*?\*/"                          # C / Rust block
    rb"|^[ \t]*(?:///|#|;|@) [^\n]*",                # individual doc / assembler lines
    re.M | re.S,
)
NOTICE = re.compile(
    rb"copyright (?!notice|holder|owner)|permission is hereby|redistribution and use|permission to use,",
    re.I,
)


def locked_packages(root: Path, target: str) -> list[dict]:
    # Cargo can fetch any target-specific sources not already cached by the build.
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target,
    ], cwd=root))
    return [p for p in metadata["packages"] if p["id"] != metadata["resolve"]["root"]]


def source_notices(path: Path) -> Iterator[str]:
    source = path.read_bytes()
    lower = source.lower()
    if b"copyright " not in lower and b"permission " not in lower and b"redistribution and use" not in lower:
        return
    for block in COMMENT.findall(source):
        if NOTICE.search(block):
            yield block.decode("utf-8")


def crate_notices(package: dict) -> Iterator[tuple[str, str]]:
    crate = f"{package['name']} {package['version']}"
    if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
        raise ValueError(f"{crate}: review non-crates.io source")
    directory = Path(package["manifest_path"]).parent
    declared = package["license_file"]
    found = False
    for path in sorted(directory.rglob("*"), key=Path.as_posix):
        if path.is_symlink():
            raise ValueError(f"{crate}: unexpected symlink")
        if not path.is_file():
            continue
        relative = path.relative_to(directory)
        name = relative.as_posix()
        license_file = LICENSE.match(path.name)
        if name == declared or license_file or ATTRIBUTION.match(path.name):
            if name == declared or (not declared and license_file and path.parent == directory):
                found = True
            text = path.read_bytes()
            if not text.strip() or b"\x00" in text:
                raise ValueError(f"{crate}: empty or invalid {name}")
            yield name, text.decode("utf-8")
        elif (path.suffix == ".rs" and (relative.parts[0] == "src" or path.parent == directory)) or (
            package["name"] in {"aws-lc-sys", "ring"} and path.suffix in {".c", ".h", ".S", ".asm", ".inl"}
        ):
            for block in source_notices(path):
                yield "source comments", block
    if not found:
        raise ValueError(f"{crate}: missing {declared or 'crate license text'}")


def render(packages: list[dict]) -> bytes:
    groups: dict[str, tuple[str, set[str]]] = {}
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        crate = f"{package['name']} {package['version']}"
        if package["license"]:
            crate += f" ({package['license']})"
        for name, text in crate_notices(package):
            # Keep original bytes; AWS-LC's two copies differ only in trailing whitespace.
            _, labels = groups.setdefault(text.rstrip(), (text, set()))
            labels.add(f"{crate}: {name}")
    if not groups:
        raise ValueError("missing dependency notices")
    sections = [
        "Third-party notices for the locked Cargo packages resolved for this target.\n"
        "Includes build, test and optional dependencies; not all are linked into the executable.\n"
        "Identical notices are shared by the packages listed above each text."
    ]
    by_heading = defaultdict(list)
    for text, labels in groups.values():
        by_heading["\n".join(sorted(labels))].append(text)
    for heading, texts in sorted(by_heading.items()):
        sections.append("\n\n".join([heading, *sorted(texts)]))
    return ("\n\n" + "=" * 72 + "\n\n").join(sections).encode("utf-8")


def reviewed(root: Path, target: str) -> bytes:
    result = render(locked_packages(root, target))
    if hashlib.sha256(result).hexdigest() != REVIEWED.get(target):
        raise ValueError(f"{target}: third-party notices changed; review per docs/releases.md")
    return result


if __name__ == "__main__":
    (target,) = sys.argv[1:]
    sys.stdout.buffer.write(render(locked_packages(Path.cwd(), target)))
