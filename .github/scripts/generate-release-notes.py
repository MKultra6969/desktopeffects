#!/usr/bin/env python3
"""Generate clean, structured GitHub Release notes from git tags, commits, and assets."""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

COMMIT_RE = re.compile(
    r"^(?P<type>[a-z]+)(?:\((?P<scope>[^)]+)\))?(?P<breaking>!)?:\s*(?P<subject>.+)$"
)
BUMP_RE = re.compile(r"^chore(?:\([^)]+\))?:\s*bump version\b", re.IGNORECASE)
PR_RE = re.compile(r"\(#(\d+)\)")

SECTIONS: list[tuple[str, tuple[str, ...]]] = [
    ("🚀 New Features", ("feat",)),
    ("🐛 Bug Fixes", ("fix",)),
    ("⚡ Performance", ("perf",)),
    ("🎨 Refactoring & UI Polish", ("refactor", "style")),
    ("📚 Documentation", ("docs",)),
    ("🛠️ Build, CI & Maintenance", ("ci", "build", "chore", "test")),
]


def git(*args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    return result.stdout.strip()


def find_previous_tag(current_tag: str) -> str | None:
    tags = [
        line.strip()
        for line in git("tag", "--sort=-v:refname").splitlines()
        if line.strip()
    ]
    if current_tag in tags:
        idx = tags.index(current_tag)
        return tags[idx + 1] if idx + 1 < len(tags) else None
    return tags[0] if tags else None


def collect_commits(prev_tag: str | None, current_tag: str) -> list[tuple[str, str]]:
    rev_range = f"{prev_tag}..{current_tag}" if prev_tag else current_tag
    raw = git("log", "--no-merges", "--format=%h%x1f%s", rev_range)
    commits: list[tuple[str, str]] = []
    for line in raw.splitlines():
        if "\x1f" not in line:
            continue
        short_hash, subject = line.split("\x1f", 1)
        if BUMP_RE.match(subject.strip()):
            continue
        commits.append((short_hash.strip(), subject.strip()))
    return commits


def format_commit(short_hash: str, subject: str, repo: str) -> tuple[str, str]:
    match = COMMIT_RE.match(subject)
    commit_type = "other"
    scope = None
    breaking = False
    desc = subject

    if match:
        commit_type = match.group("type").lower()
        scope = match.group("scope")
        breaking = bool(match.group("breaking"))
        desc = match.group("subject").strip()

    if desc:
        desc = desc[0].upper() + desc[1:]

    desc = PR_RE.sub(
        lambda m: f"([#{m.group(1)}](https://github.com/{repo}/pull/{m.group(1)}))",
        desc,
    )

    prefix = ""
    if breaking:
        prefix += "**BREAKING:** "
    if scope:
        prefix += f"**{scope}:** "

    commit_link = f"[`{short_hash}`](https://github.com/{repo}/commit/{short_hash})"
    return commit_type, f"- {prefix}{desc} ({commit_link})"


def format_size(num_bytes: int) -> str:
    if num_bytes >= 1024 * 1024:
        return f"{num_bytes / (1024 * 1024):.1f} MiB"
    if num_bytes >= 1024:
        return f"{num_bytes / 1024:.1f} KiB"
    return f"{num_bytes} B"


def collect_assets(assets_dir: Path | None) -> list[tuple[str, int, str | None]]:
    if assets_dir is None or not assets_dir.is_dir():
        return []

    checksums: dict[str, str] = {}
    for sha_file in sorted(assets_dir.glob("*.sha256")):
        for line in sha_file.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.strip().split()
            if len(parts) >= 2 and len(parts[0]) == 64:
                fname = Path(parts[1].lstrip("*")).name
                checksums[fname] = parts[0]

    entries: list[tuple[str, int, str | None]] = []
    for path in sorted(assets_dir.iterdir()):
        if not path.is_file() or path.name.endswith(".sha256"):
            continue
        entries.append((path.name, path.stat().st_size, checksums.get(path.name)))
    return entries


def build_notes(
    tag: str,
    repo: str,
    assets_dir: Path | None,
    highlights_dir: Path | None,
) -> str:
    version = tag.lstrip("vV")
    prev_tag = find_previous_tag(tag)
    commits = collect_commits(prev_tag, tag)

    grouped: dict[str, list[str]] = {title: [] for title, _ in SECTIONS}
    other_items: list[str] = []

    for short_hash, subject in commits:
        ctype, bullet = format_commit(short_hash, subject, repo)
        placed = False
        for title, types in SECTIONS:
            if ctype in types:
                grouped[title].append(bullet)
                placed = True
                break
        if not placed:
            other_items.append(bullet)

    bundle_name = f"desktopeffects-{version}-linux-x86_64"
    win_bundle_name = f"desktopeffects-{version}-windows-x86_64"
    macos_bundle_name = f"desktopeffects-{version}-macos-universal"
    assets = collect_assets(assets_dir)
    has_windows_asset = any(name.endswith(".zip") and "windows" in name.lower() for name, _, _ in assets)
    has_macos_asset = any(name.endswith(".zip") and "macos" in name.lower() for name, _, _ in assets)

    badges: list[str] = [
        f"[![Release](https://img.shields.io/badge/Release-{tag}-025E5E?style=for-the-badge)](https://github.com/{repo}/releases/tag/{tag})",
        f"[![Linux x86_64](https://img.shields.io/badge/Linux-x86__64%20%28glibc%20%2B%20musl%29-FCC624?style=for-the-badge&logo=linux&logoColor=black)](https://github.com/{repo}#installation)",
    ]
    if has_windows_asset:
        badges.append(
            f"[![Windows x86_64 UNSTABLE](https://img.shields.io/badge/Windows-x86__64%20%28UNSTABLE%29-0078D6?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/{repo}#installation)"
        )
    if has_macos_asset:
        badges.append(
            f"[![macOS Universal UNSTABLE](https://img.shields.io/badge/macOS-Universal%20%28UNSTABLE%29-555555?style=for-the-badge&logo=apple&logoColor=white)](https://github.com/{repo}#installation)"
        )
    badges.append(
        f"[![License: WTFPL](https://img.shields.io/badge/License-WTFPL-2E9E76?style=for-the-badge)](https://github.com/{repo}/blob/main/LICENSE)"
    )

    lines: list[str] = [
        '<div align="center">',
        "",
        f"# ❄️ DesktopEffects {tag}",
        "",
        "**GPU-accelerated, click-through snow, rain, and atmospheric overlay for multi-monitor desktops.**",
        "",
        *badges,
        "",
        "</div>",
        "",
        "---",
        "",
    ]

    if highlights_dir is not None:
        custom_file = highlights_dir / f"{tag}.md"
        if custom_file.is_file():
            custom = custom_file.read_text(encoding="utf-8").strip()
            if custom:
                lines.extend([custom, "", "---", ""])

    lines.append("## ✨ What's Changed")
    lines.append("")

    any_section = False
    for title, _ in SECTIONS:
        items = grouped[title]
        if items:
            any_section = True
            lines.append(f"### {title}")
            lines.extend(items)
            lines.append("")

    if other_items:
        any_section = True
        lines.append("### 🔹 Other Changes")
        lines.extend(other_items)
        lines.append("")

    if not any_section:
        lines.append("_Maintenance release._")
        lines.append("")

    lines.extend(
        [
            "---",
            "",
            "## 📦 Installation & Update",
            "",
            "### Automatic update",
            "Existing user installs (`~/.local/bin` on Linux, portable folder on Windows, or `/Applications/DesktopEffects.app` on macOS) update automatically in the background (can be toggled off in **Settings → Overview → Updates**), or run manually:",
            "```bash",
            "desktopeffects --update",
            "```",
            "",
            "### Linux `x86_64` bundle (`glibc >= 2.30` + dynamic `musl`)",
            "Includes both binaries, desktop launchers, icon, and the GNOME Shell extension:",
            "```bash",
            f"tar -xzf {bundle_name}.tar.gz",
            f"cd {bundle_name}",
            "./install.sh          # ~/.local (no sudo) — or: sudo ./install.sh --system",
            "```",
            "",
            "<details>",
            "<summary><strong>GNOME Wayland (45–50) first-time setup</strong></summary>",
            "",
            "GNOME Shell scans newly installed extensions on session startup. After the first `./install.sh`, sign out and back in once, then run:",
            "```bash",
            "gnome-extensions enable desktopeffects@desktopeffects.org",
            "```",
            "</details>",
            "",
        ]
    )

    if has_windows_asset:
        lines.extend(
            [
                "### Windows `x86_64` portable archive (`UNSTABLE`)",
                f"Download `{win_bundle_name}.zip`, extract it, and run `desktopeffects.exe` (`desktopeffects.exe --settings` opens settings).",
                "",
            ]
        )

    if has_macos_asset:
        lines.extend(
            [
                "### macOS Universal `.app` bundle (`arm64` + `x86_64`, macOS 13+) (`UNSTABLE`)",
                f"Download `{macos_bundle_name}.zip`, extract and move `DesktopEffects.app` to `/Applications`, then clear quarantine once (ad-hoc signed):",
                "```bash",
                "xattr -cr /Applications/DesktopEffects.app",
                "```",
                "",
            ]
        )

    if assets:
        lines.extend(
            [
                "---",
                "",
                "## 🔐 Downloads & Checksums",
                "",
                "| Asset | Size | SHA-256 |",
                "| :--- | :---: | :--- |",
            ]
        )
        for name, size, sha in assets:
            url = f"https://github.com/{repo}/releases/download/{tag}/{name}"
            sha_cell = f"`{sha}`" if sha else "—"
            lower_name = name.lower()
            suffix = " *(UNSTABLE)*" if ("windows" in lower_name or "macos" in lower_name) else ""
            lines.append(f"| [`{name}`]({url}){suffix} | `{format_size(size)}` | {sha_cell} |")
        lines.extend(
            [
                "",
                "<details>",
                "<summary>Verify integrity with <code>sha256sum</code></summary>",
                "",
                "```bash",
                f"sha256sum -c {bundle_name}.tar.gz.sha256",
                "```",
                "</details>",
                "",
            ]
        )

    lines.append("---")
    lines.append("")
    if prev_tag:
        compare_url = f"https://github.com/{repo}/compare/{prev_tag}...{tag}"
        lines.append(f"**Full Changelog:** [`{prev_tag}...{tag}`]({compare_url})")
    else:
        commits_url = f"https://github.com/{repo}/commits/{tag}"
        lines.append(f"**Full Changelog:** [`{tag}`]({commits_url})")
    lines.append("")

    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate formatted GitHub release notes.")
    parser.add_argument("--tag", required=True, help="Release tag (e.g. v0.3.0)")
    parser.add_argument(
        "--repo",
        default=os.environ.get("GITHUB_REPOSITORY", "MKultra6969/desktopeffects"),
        help="GitHub repository in owner/name format",
    )
    parser.add_argument(
        "--assets-dir",
        type=Path,
        default=None,
        help="Directory containing release archives and .sha256 files",
    )
    parser.add_argument(
        "--highlights-dir",
        type=Path,
        default=Path(".github/release-notes"),
        help="Optional directory with per-tag highlight markdown files (<tag>.md)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Write notes to file instead of stdout",
    )
    args = parser.parse_args()

    notes = build_notes(args.tag, args.repo, args.assets_dir, args.highlights_dir)
    if args.output:
        args.output.write_text(notes, encoding="utf-8")
    else:
        sys.stdout.write(notes)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
