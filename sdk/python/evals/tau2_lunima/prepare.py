"""Extract the pinned upstream sources and export their locked package versions."""

from __future__ import annotations

import argparse
import hashlib
import tomllib
from pathlib import Path
from zipfile import ZipFile

REVISION = "f8de30c298689cbe0117d76a378e7315a17e5bd8"
ARCHIVE_SHA256 = "5559091bc3cd95b8b0d7d2f9b4a9845ab626fd518e49ca45938cf12ff590d01d"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    archive = args.archive.resolve(strict=True)
    with archive.open("rb") as data:
        if hashlib.file_digest(data, "sha256").hexdigest() != ARCHIVE_SHA256:
            raise ValueError("Source archive differs from the verified upstream release")
    destination = archive.parent / "upstream"
    if destination.exists():
        raise FileExistsError(f"Upstream source destination already exists: {destination}")
    extracted = archive.parent / f"tau2-bench-{REVISION}"
    if extracted.exists():
        raise FileExistsError(f"Upstream extraction destination already exists: {extracted}")
    with ZipFile(archive) as release:
        release.extractall(archive.parent)
    extracted.rename(destination)
    lock = tomllib.loads((destination / "pdm.lock").read_text(encoding="utf-8"))
    requirements = []
    for package in lock["package"]:
        requirement = f"{package['name']}=={package['version']}"
        if "marker" in package:
            requirement += f"; {package['marker']}"
        requirements.append(requirement)
    # The original PDM lock was built for Python 3.13. Keep its versions and
    # markers, so the resolver can select compatible Python 3.12 binary wheels.
    (archive.parent / "locked-deps.txt").write_text(
        "\n".join(requirements) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
