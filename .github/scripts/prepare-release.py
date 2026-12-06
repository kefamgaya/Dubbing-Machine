"""Create one Tauri update manifest after every platform has built."""

import base64
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sys


PLATFORMS = (
    ("windows-x64", "windows-x86_64", "*.exe", "windows-x64-setup.exe", None),
    ("macos-arm64", "darwin-aarch64", "*.dmg", "macos-arm64.dmg", "*.app.tar.gz"),
    ("macos-x64", "darwin-x86_64", "*.dmg", "macos-x64.dmg", "*.app.tar.gz"),
    ("linux-x64", "linux-x86_64", "*.AppImage", "linux-x64.AppImage", None),
)


def exactly_one(folder, pattern):
    paths = [path for path in folder.rglob(pattern) if path.is_file()]
    if len(paths) != 1:
        raise ValueError(f"Expected one {pattern} under {folder}, got {len(paths)}")
    return paths[0]


def checksums(folder):
    with (folder / "SHA256SUMS.txt").open("w", encoding="utf-8") as output:
        for path in sorted(folder.iterdir()):
            if path.name == "SHA256SUMS.txt":
                continue
            digest = hashlib.sha256()
            with path.open("rb") as source:
                for chunk in iter(lambda: source.read(1024 * 1024), b""):
                    digest.update(chunk)
            output.write(f"{digest.hexdigest()}  {path.name}\n")


def prepare(bundles, release, tag, repository):
    if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
        raise ValueError(f"Invalid stable app release tag {tag}")
    version = tag[1:]
    release.mkdir()
    platforms = {}
    release_url = f"https://github.com/{repository}/releases/download/{tag}"
    for artifact, target, installer, installer_name, archive in PLATFORMS:
        folder = bundles / f"dubbing-machine-{artifact}"
        installer_name = f"Dubbing-Machine-{version}-{installer_name}"
        installer_path = exactly_one(folder, installer)
        shutil.copyfile(installer_path, release / installer_name)
        update_path = installer_path
        update_name = installer_name
        if archive:
            update_path = exactly_one(folder, archive)
            update_name = f"Dubbing-Machine-{version}-{artifact}.app.tar.gz"
            shutil.copyfile(update_path, release / update_name)
        signature = Path(f"{update_path}.sig").read_text(encoding="utf-8").strip()
        signature_lines = base64.b64decode(signature, validate=True).decode("utf-8").splitlines()
        if len(signature_lines) != 4 or f"version:{version}" not in signature_lines[2].split("\t"):
            raise ValueError(f"Tauri signature for {target} must be signed for {version}")
        (release / f"{update_name}.sig").write_text(f"{signature}\n", encoding="utf-8")
        platforms[target] = {"signature": signature, "url": f"{release_url}/{update_name}"}
    manifest = {
        "version": version,
        "pub_date": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "platforms": platforms,
    }
    (release / "latest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    checksums(release)


if __name__ == "__main__":
    prepare(Path(sys.argv[1]), Path(sys.argv[2]), os.environ["GITHUB_REF_NAME"], os.environ["GITHUB_REPOSITORY"])
