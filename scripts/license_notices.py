"""Emit notices for the locked host build, including folded-in native and web assets."""

import json
from pathlib import Path
import re
import subprocess
from zipfile import ZipFile


def output(*args):
    return subprocess.check_output(args, text=True)


def notices(package):
    root = Path(package["manifest_path"]).parent
    name = package["name"]
    files = sorted(
        path for path in root.iterdir()
        if path.is_file() and path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"))
    )
    for path in files:
        yield path.read_text(encoding="utf-8")

    # These three crates declare Apache-2.0 (an option for roaring) in
    # their manifests but do not ship a standalone licence in their crates.
    if not files:
        if name not in {"croaring", "croaring-sys", "roaring"} or "Apache-2.0" not in package["license"]:
            raise ValueError(f"Review missing licence text for {name}")
        yield "Apache License 2.0, reproduced with Swagger UI below. Authors: " + ", ".join(package["authors"])

    if name == "utoipa-swagger-ui-vendored":
        archive, = (root / "res").glob("*.zip")
        with ZipFile(archive) as bundle:
            for filename in ("LICENSE", "NOTICE"):
                entry, = (p for p in bundle.namelist() if p.endswith("/" + filename))
                yield entry + "\n" + bundle.read(entry).decode("utf-8")
    if name == "libsqlite3-sys":
        yield "SQLite is in the public domain. https://sqlite.org/copyright.html"
    if name == "croaring-sys":
        # The amalgamation includes the CRoaring licence and a separate
        # BSD notice for the CPU detection code.
        source = (root / "CRoaring/roaring.c").read_text(encoding="utf-8")
        credits = [s for s in re.findall(r"/\*.*?\*/", source, re.S) if "copyright" in s.lower()]
        if not any("Redistributions in binary form" in c for c in credits):
            raise ValueError("Review the bundled CRoaring notices")
        yield from credits


def main():
    host = next(line.split()[1] for line in output("rustc", "-vV").splitlines() if line.startswith("host:"))
    metadata = json.loads(output("cargo", "metadata", "--locked", "--offline", "--format-version", "1",
                                 "--filter-platform", host))
    texts = {}
    for package in metadata["packages"]:
        if package["id"] in metadata["workspace_members"]:
            continue
        label = f"{package['name']} {package['version']} ({package['license']})"
        for text in notices(package):
            texts.setdefault(text.strip(), []).append(label)
    for text, packages in texts.items():
        print("=" * 72, *packages, "", text, "", sep="\n")


if __name__ == "__main__":
    main()
