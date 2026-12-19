#!/usr/bin/env python3
"""Bump the Suramak version everywhere it is mirrored.

Updates: Cargo.toml ([workspace.package] version), packaging/Info.plist
(CFBundleShortVersionString + CFBundleVersion), Windows resource/manifest/
installer files (packaging/windows/suramak.{rc,manifest,iss},
suramak-cli.{rc,manifest}), android/app/build.gradle.kts (versionCode +
versionName), and rotates CHANGELOG.md ([Unreleased] -> [X.Y.Z] - date).

Usage: python3 scripts/bump_version.py X.Y.Z[-pre]
"""
import datetime
import pathlib
import plistlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def bump_cargo(version: str) -> None:
    path = ROOT / "Cargo.toml"
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    in_section = False
    done = False
    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("["):
            in_section = stripped == "[workspace.package]"
        elif in_section and stripped.startswith("version") and not done:
            lines[i] = re.sub(r'"[^"]+"', f'"{version}"', line)
            done = True
    if not done:
        sys.exit("Cargo.toml: no version line found in [workspace.package]")
    path.write_text("".join(lines), encoding="utf-8")


def bump_plist(version: str) -> None:
    path = ROOT / "packaging" / "Info.plist"
    with open(path, "rb") as fh:
        data = plistlib.load(fh)
    data["CFBundleShortVersionString"] = version
    data["CFBundleVersion"] = version  # make-app.sh overrides with the git build number
    with open(path, "wb") as fh:
        plistlib.dump(data, fh, sort_keys=False)


def _sub_required(pattern: str, repl: str, text: str, label: str) -> str:
    updated, count = re.subn(pattern, repl, text)
    if count == 0:
        sys.exit(f"{label}: pattern not found ({pattern})")
    return updated


def bump_windows_rc(version: str) -> None:
    """Sync all Windows resource, manifest, and installer version literals.

    `crates/suramak-ui/build.rs` and `crates/suramak-cli/build.rs` fail the
    build when `.rc` or `.manifest` literals drift from CARGO_PKG_VERSION, and
    `packaging/windows/suramak.iss` stamps the Inno Setup installer version.
    """
    base = version.split("-")[0]
    numeric_comma = base.replace(".", ",") + ",0"
    numeric_dot = base + ".0"

    for name in ("suramak.rc", "suramak-cli.rc"):
        path = ROOT / "packaging" / "windows" / name
        text = path.read_text(encoding="utf-8")
        text = _sub_required(r"(?m)^FILEVERSION .*$", f"FILEVERSION {numeric_comma}", text, name)
        text = _sub_required(r"(?m)^PRODUCTVERSION .*$", f"PRODUCTVERSION {numeric_comma}", text, name)
        text = _sub_required(r'VALUE "FileVersion", "[^"]*"', f'VALUE "FileVersion", "{version}"', text, name)
        text = _sub_required(r'VALUE "ProductVersion", "[^"]*"', f'VALUE "ProductVersion", "{version}"', text, name)
        path.write_text(text, encoding="utf-8")

    for name, identity in (("suramak.manifest", "dev.suramak.app"), ("suramak-cli.manifest", "dev.suramak.cli")):
        path = ROOT / "packaging" / "windows" / name
        text = path.read_text(encoding="utf-8")
        text = _sub_required(
            rf'(name="{re.escape(identity)}"\s+version=")[^"]+(")',
            rf"\g<1>{numeric_dot}\g<2>",
            text,
            name,
        )
        path.write_text(text, encoding="utf-8")

    iss_path = ROOT / "packaging" / "windows" / "suramak.iss"
    iss_text = iss_path.read_text(encoding="utf-8")
    iss_text = _sub_required(
        r'(?m)^(\s*#define\s+MyAppVersion\s+)"[^"]+"',
        rf'\g<1>"{version}"',
        iss_text,
        "suramak.iss",
    )
    iss_path.write_text(iss_text, encoding="utf-8")


def bump_gradle(version: str) -> None:
    """M13h: the Android versionCode/Name (MAJOR*100000 + MINOR*100 + PATCH;
    0.4.1 -> 401) stays in sync with the desktop versions."""
    major, minor, patch = (int(x) for x in version.split("-")[0].split("."))
    code = major * 100000 + minor * 100 + patch
    path = ROOT / "android" / "app" / "build.gradle.kts"
    text = path.read_text(encoding="utf-8")
    text = _sub_required(r"versionCode = \d+", f"versionCode = {code}", text, "build.gradle.kts")
    text = _sub_required(r'versionName = "[^"]+"', f'versionName = "{version}"', text, "build.gradle.kts")
    path.write_text(text, encoding="utf-8")


def rotate_changelog(version: str) -> None:
    path = ROOT / "CHANGELOG.md"
    text = path.read_text(encoding="utf-8")
    today = datetime.date.today().isoformat()
    if "## [Unreleased]" not in text:
        sys.exit("CHANGELOG.md: no [Unreleased] section to rotate")
    text = text.replace("## [Unreleased]",
                        f"## [Unreleased]\n\n## [{version}] - {today}", 1)
    path.write_text(text, encoding="utf-8")


def main() -> None:
    if len(sys.argv) != 2 or not re.fullmatch(r"\d+\.\d+\.\d+(-[\w.]+)?", sys.argv[1]):
        sys.exit(__doc__)
    version = sys.argv[1]
    bump_cargo(version)
    bump_plist(version)
    bump_windows_rc(version)
    bump_gradle(version)
    rotate_changelog(version)
    print(
        f"bumped to {version}: Cargo.toml, packaging/Info.plist, "
        "packaging/windows/suramak.{rc,manifest,iss}, "
        "packaging/windows/suramak-cli.{rc,manifest}, "
        "android/app/build.gradle.kts, CHANGELOG.md"
    )


if __name__ == "__main__":
    main()
