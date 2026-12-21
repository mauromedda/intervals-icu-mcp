# Installing and releasing intervals-icu-mcp

## Choose a download

Check [GitHub Releases](https://github.com/mauromedda/intervals-icu-mcp/releases) for a published
tag. **`v0.2.0` is an example, not a claim that it's available.** If there isn't a suitable
release, [build from source](../README.md).

Download `SHA256SUMS` and **one** `intervals-icu-mcp-<tag>-<target>.<extension>` from the same
release, not GitHub's automatic source archives. The commands below do this for you.

| System | Processor | Target | Extension |
| --- | --- | --- | --- |
| macOS | Intel | `x86_64-apple-darwin` | `tar.gz` |
| macOS | Apple Silicon | `aarch64-apple-darwin` | `tar.gz` |
| Linux | x64 | `x86_64-unknown-linux-gnu` | `tar.gz` |
| Linux | ARM64 | `aarch64-unknown-linux-gnu` | `tar.gz` |
| Windows | x64 | `x86_64-pc-windows-msvc` | `zip` |
| Windows | ARM64 | `aarch64-pc-windows-msvc` | `zip` |

Linux builds use glibc on Ubuntu 24.04, not musl; older distributions may need a source build.
Windows may need Microsoft's [Visual C++ runtime](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).
Each archive contains the executable at its root, `README.md`, `docs/releases.md` and
`THIRD-PARTY-NOTICES.txt`. Keep the notices with any copy you redistribute. They cover
third-party dependencies, not a license grant for this project.
The checksums detect damaged or mismatched downloads, not a compromised publisher. There is
no Developer ID notarization or Windows code signing. If your system blocks a binary, don't
disable its protections; review and build the source instead.

## macOS and Linux (Bash)

Use a native terminal (`uname -m` can report `x86_64` under Rosetta). Change `tag` to the
published version. This replaces any previous binary at the printed path; no sudo needed.

```bash
(
  set -euo pipefail
  tag=v0.2.0
  case "$(uname -m)" in
    arm64|aarch64) arch=aarch64 ;;
    x86_64) arch=x86_64 ;;
    *) echo 'Unsupported CPU' >&2; exit 1 ;;
  esac
  case "$(uname -s)" in
    Darwin) target=$arch-apple-darwin; hash=(shasum -a 256) ;;
    Linux) target=$arch-unknown-linux-gnu; hash=(sha256sum) ;;
    *) echo 'Unsupported OS' >&2; exit 1 ;;
  esac
  base=https://github.com/mauromedda/intervals-icu-mcp/releases/download/$tag
  file=intervals-icu-mcp-$tag-$target.tar.gz
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  cd "$tmp"
  curl -fsSL "$base/$file" -o "$file"
  curl -fsSL "$base/SHA256SUMS" -o SHA256SUMS
  actual=$("${hash[@]}" "$file" | awk '{print $1}')
  expected=$(awk -v file="$file" '$2 == file {print $1}' SHA256SUMS)
  [[ -n "$actual" && "$actual" == "$expected" ]] || { echo 'Checksum failed' >&2; exit 1; }
  tar -xzf "$file" intervals-icu-mcp
  exe=$HOME/.local/bin/intervals-icu-mcp
  mkdir -p "$HOME/.local/bin"
  install -m 755 intervals-icu-mcp "$exe"
  echo "$exe"
  "$exe" --version
  "$exe" --help
)
```

## Windows (PowerShell 7)

Change `$tag` to the published version. This replaces the executable under your local Programs
folder, without changing PATH or requiring administrator rights.

```powershell
$ErrorActionPreference = 'Stop'
$tag = 'v0.2.0'
$target = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()) {
    'X64'   { 'x86_64-pc-windows-msvc' }
    'Arm64' { 'aarch64-pc-windows-msvc' }
    default { throw 'Unsupported CPU' }
}
$base = "https://github.com/mauromedda/intervals-icu-mcp/releases/download/$tag"
$file = "intervals-icu-mcp-$tag-$target.zip"
$tmp = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid()))
$zip = Join-Path $tmp $file
$sums = Join-Path $tmp 'SHA256SUMS'
Invoke-WebRequest "$base/$file" -OutFile $zip
Invoke-WebRequest "$base/SHA256SUMS" -OutFile $sums
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash
if ((Get-Content -LiteralPath $sums) -notcontains "$hash  $file") { throw 'Checksum failed' }
Expand-Archive -LiteralPath $zip -DestinationPath (Join-Path $tmp 'expanded')
$bin = Join-Path $env:LOCALAPPDATA 'Programs\intervals-icu-mcp'
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$exe = Join-Path $bin 'intervals-icu-mcp.exe'
Copy-Item -LiteralPath (Join-Path $tmp 'expanded\intervals-icu-mcp.exe') -Destination $exe -Force
$exe
& $exe --version
& $exe --help
```

Check the version against the tag (without `v`). Set your [MCP client's command](https://github.com/mauromedda/intervals-icu-mcp/blob/main/docs/clients.md)
to the printed **absolute path**, including `.exe` on Windows. Use no arguments for stdio; the
client starts the process. Running it with no arguments in a terminal waits for MCP input.
Tool discovery needs no account. Follow the [README](../README.md) for optional credentials;
never pass them in arguments. To uninstall, stop the client and remove
its server entry and the installed executable.

## Maintainers: build-only rehearsal

The [Release workflow](https://github.com/mauromedda/intervals-icu-mcp/blob/main/.github/workflows/release.yml)
must already exist on the default branch for manual dispatch. Select **Actions → Release → Run
workflow** and a trusted branch, or run:

```sh
gh workflow run release.yml --ref main
```

Manual branch runs don't publish. They use the manifest version for filenames. Check that the run
produces six archives and `SHA256SUMS` under **Artifacts**. Download into one directory and run
`sha256sum --check SHA256SUMS` (macOS: `shasum -a 256 -c SHA256SUMS`). These are temporary
Actions artifacts, not public Releases.

The Linux check runs the release tests (Python 3.11+), including locked notice generation for
all six targets, formatting, Clippy and all locked Cargo tests. The workflow pins Rust for consistency.
Each [hosted runner](https://github.com/actions/runner-images#available-images) runs the stdio
integration tests and builds its native release binary with `--locked`. It extracts the archive
into a fresh directory and checks `--version`, `--help`, MCP `initialize` and all 11 required
`tools/list` names without credentials. Windows ARM64 uses the image's MSVC and clang-cl tools.
The locked `aws-lc-sys` supports bundled NASM objects as a fallback on Windows x64 only.
No signing keys, Intervals account or personal token are needed.

## Maintainers: reproduce and review third-party notices

From the repository root with the workflow's Rust toolchain, generate a review copy for any
listed target. No cross-compiler is needed. Cargo may fetch missing locked crates; set
`CARGO_NET_OFFLINE=true` only if all required sources are cached.

```bash
mkdir -p target
target=x86_64-unknown-linux-gnu
python3 -B .github/scripts/notices.py "$target" > "target/$target.notices"
sha256sum "target/$target.notices"  # macOS: shasum -a 256
```

The generator uses `cargo metadata --locked --format-version 1 --filter-platform <target>`.
It includes every resolved crate except the project itself, conservatively including build,
test and optional dependencies. It groups identical texts from crate license and attribution
files, including nested files, and collects source notices such as AWS-LC's ISC copyrights
and bundled Jitter Entropy terms. It doesn't substitute SPDX names for missing licenses.

Packaging regenerates the file in memory and requires a reviewed SHA-256 for that target.
After dependency changes, compare the six outputs with the previous revision and inspect
changed crates for additional license files, `NOTICE`, bundled code and inline attributions.
File and comment matching cannot decide licensing obligations. Fix missing coverage before
updating `REVIEWED` in `.github/scripts/notices.py`; don't just refresh hashes. Commit the
reviewed hash changes with the lockfile, not the generated files. Run the offline fixture
suite with `python3 -B tests/release_workflow.py`, or the full CI check with
`RELEASE_TEST_LOCKED_NOTICES=1 python3 -B tests/release_workflow.py`.

To reproduce a native package locally (Bash, Linux or macOS), use the matching tag and an
empty `dist/`. Remap compiler source paths as in CI to avoid embedding local directories in
Rust diagnostics. On Windows follow the workflow's Git Bash path conversion and NASM setup.

```bash
set -e
export TAG=v0.2.0 TARGET=$(rustc --print host-tuple)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$cargo_home=cargo"$'\x1f'"--remap-path-prefix=$PWD=workspace"
cargo build --locked --release --target "$TARGET" --bin intervals-icu-mcp
python3 -B .github/scripts/release.py package
```

## Maintainers: publish a version

1. Strongly recommended: protect the default branch and use a `v*` tag ruleset to restrict
   creation, updates and deletion. A workflow runs from the tagged revision, so restrict who can
   push tags. Enable Actions, the listed hosted runners and official actions. Repository or
   organization policy must allow `contents: write` for the final job's `GITHUB_TOKEN`.
2. Set `[package].version` in `Cargo.toml` to the new `X.Y.Z` (no `v` or suffix). Run `cargo check`
   to refresh `Cargo.lock`, inspect both diffs and commit them together. Merge the reviewed
   changes to the default branch and rehearse that revision as above.
3. From a clean checkout of the exact reviewed default-branch commit, verify the local version
   and push **only a new tag**. Example for `main` and `0.2.0`:

   ```bash
   set -e
   git fetch origin main --tags
   git merge-base --is-ancestor HEAD origin/main
   cargo check --locked
   version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
   test "$version" = 0.2.0
   git tag -a "v$version" -m "Release v$version" HEAD
   git push origin "refs/tags/v$version"
   ```

4. Monitor Actions. Only a new matching tag whose commit is on the default branch can publish.
   After all gates pass, a separate job rechecks checksums and the remote tag commit.
   `gh release create --verify-tag` attaches the archives and manifest before publishing. Verify the assets
   on the Releases page. A duplicate release isn't overwritten.

If publication fails, check for a draft or published release before retrying. Rerunning failed
jobs uses the original tag's workflow, so retry only transient failures. For a workflow or code
fix, merge the fix and release a new version with a new tag. Never move the original tag.
