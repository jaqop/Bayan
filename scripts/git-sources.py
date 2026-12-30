#!/usr/bin/env python3
"""Lists the source package of every program inside the pinned PortableGit.

  git-sources.py <resources/git.json> <package-versions.txt> <out.tsv>

package-versions.txt is in the etc folder of the unpacked PortableGit.

Run by hand when resources/git.json changes; the list it writes is
resources/git-sources.tsv, which scripts/package-git-sources.ps1 fetches from
and checks by SHA-256. Bayan hands out Git's programs, so it has to hand out
their source from the same place (GPL version 2, section 3). It stops at the
first program whose source it cannot find: a list with a hole is no list.

Git for Windows builds some packages itself and publishes their source with
them in its pacman-repo; the rest are MSYS2's, whose server keeps the source
of old versions too.
"""
import concurrent.futures
import hashlib
import io
import json
import re
import sys
import tarfile
import urllib.error
import urllib.parse
import urllib.request

OWN = "https://raw.githubusercontent.com/git-for-windows/pacman-repo/refs/heads/x86_64"
OWN_FILES = "https://github.com/git-for-windows/pacman-repo/releases/download"
MSYS2 = "https://repo.msys2.org"
MINGW = "mingw-w64-ucrt-x86_64-"


def get(url):
    request = urllib.request.Request(url, headers={"User-Agent": "git-sources"})
    for attempt in range(4):
        try:
            with urllib.request.urlopen(request, timeout=300) as answer:
                return answer.read()
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            if attempt == 3:
                raise
        except OSError:
            if attempt == 3:
                raise


def untar(data):
    """A pacman database is a tar in whatever packing its server likes."""
    if data[:4] == b"\x28\xb5\x2f\xfd":
        import subprocess

        data = subprocess.run(["zstd", "-dc"], input=data, capture_output=True, check=True).stdout
    return tarfile.open(fileobj=io.BytesIO(data))


def bases(url):
    """Which source package each program comes from."""
    found = {}
    with untar(get(url)) as tar:
        for member in tar:
            if member.name.endswith("/desc"):
                text = tar.extractfile(member).read().decode()
                field = dict(re.findall(r"%(\w+)%\n(.*)", text))
                found[field["NAME"].lower()] = (field["NAME"], field.get("BASE", field["NAME"]))
    return found


def main():
    pin, listed, out = sys.argv[1:4]
    with open(pin, encoding="utf-8") as source:
        archive = json.load(source)["file"]
    own, theirs = {}, {}
    for name in ("x86_64", "ucrt64"):
        own.update(bases(f"{OWN}/git-for-windows-{name}.db"))
    for part in ("msys/x86_64/msys.db", "mingw/ucrt64/ucrt64.db"):
        theirs.update(bases(f"{MSYS2}/{part}"))

    wanted = {}
    missing = []
    for line in dict.fromkeys(open(listed, encoding="utf-8").read().splitlines()):
        if not line.strip():
            continue
        name, version = line.split()
        real, base = own.get(name) or theirs.get(name) or (name, name)
        # Git for Windows' own build of this very version? One source package
        # makes the program for every kind of PC, and it may have been
        # published with the build for another.
        urls = []
        for built in dict.fromkeys((real, real.replace(MINGW, "mingw-w64-x86_64-"))):
            versions = get(f"{OWN}/{urllib.parse.quote(built)}.versions.json")
            tag = json.loads(versions).get(version) if versions else None
            if tag:
                for ending in ("gz", "zst", "xz"):
                    urls.append(f"{OWN_FILES}/{tag}/{base}-{version}.src.tar.{ending}")
        base = (theirs.get(name) or (name, base))[1]
        part = "mingw" if name.startswith("mingw-w64-") else "msys"
        for ending in ("zst", "gz", "xz"):
            file = urllib.parse.quote(f"{base}-{version}.src.tar.{ending}")
            urls.append(f"{MSYS2}/{part}/sources/{file}")
        wanted.setdefault(tuple(urls), []).append(f"{name}={version}")

    def fetch(item):
        urls, names = item
        for url in urls:
            data = get(url)
            if data:
                file = urllib.parse.unquote(url.rsplit("/", 1)[1])
                return file, url, hashlib.sha256(data).hexdigest(), len(data), names
        return None, urls, None, 0, names

    rows = []
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        for file, url, digest, size, names in pool.map(fetch, wanted.items()):
            if file:
                rows.append((file, digest, str(size), url, " ".join(names)))
            else:
                missing.append(f"{' '.join(names)}: {url[0]} (and {len(url) - 1} more)")
    rows.sort()
    with open(out, "w", encoding="utf-8", newline="\n") as target:
        target.write(f"# {archive}\n# file\tsha256\tbytes\turl\tprograms\n")
        target.writelines("\t".join(row) + "\n" for row in rows)
    print(f"{len(rows)} source packages, {sum(int(r[2]) for r in rows) / 1e6:.0f} MB")
    if missing:
        print("No source found for:", *missing, sep="\n  ")
        sys.exit(1)


if __name__ == "__main__":
    main()
