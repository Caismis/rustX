"""Install CI prerequisites with bounded Ubuntu mirror failover."""

import argparse
import pathlib
import subprocess


MIRROR_LIST = pathlib.Path("/etc/apt/apt-mirrors.txt")
SOURCES_DIR = pathlib.Path("/etc/apt/sources.list.d")
MIRRORS = (
    "https://archive.ubuntu.com/ubuntu/\tpriority:1\n"
    "http://azure.archive.ubuntu.com/ubuntu/\tpriority:2\n"
)
APT_OPTIONS = [
    "-o", "Acquire::http::Timeout=10",
    "-o", "Acquire::https::Timeout=10",
    "-o", "Acquire::Retries=0",
    "-o", "APT::Update::Error-Mode=any",
]


def disable_microsoft_source():
    # The ubuntu-26.04 image ships a packages.microsoft.com signed source whose
    # index intermittently answers HTTP 429. Nothing installed here comes from
    # that repo, and Error-Mode=any turns its outage into a hard job failure.
    if not SOURCES_DIR.is_dir():
        return
    for path in sorted(SOURCES_DIR.iterdir()):
        if path.suffix not in {".list", ".sources"}:
            continue
        if "packages.microsoft.com" in path.read_text(errors="replace"):
            path.rename(path.with_name(path.name + ".disabled"))


def install(packages):
    # Keep the runner's signed suites, components and keyrings. APT's mirror
    # transport tries the official archive first, then the runner's Azure
    # Ubuntu mirror for failed acquisitions, under the same bounded timeouts.
    if not MIRROR_LIST.is_file():
        raise RuntimeError("the GitHub Ubuntu runner's APT mirror list is missing")
    MIRROR_LIST.write_text(MIRRORS)
    disable_microsoft_source()
    # These connection/idle deadlines let APT try the next mirror promptly;
    # there are no additional per-file retries. An index failure stops
    # installation rather than using stale metadata from the previous mirror.
    subprocess.run(["apt-get", *APT_OPTIONS, "update"], check=True)
    subprocess.run(["apt-get", *APT_OPTIONS, "install", "--yes", *packages], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("packages", nargs="+")
    install(parser.parse_args().packages)
