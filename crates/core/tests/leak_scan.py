"""Scan synthetic profiles only. Exit 1 on matches, 2 on incomplete scan."""
import argparse
import base64
import gzip
import io
import pathlib
import urllib.parse
import zipfile


def variants(marker):
    raw = marker.encode()
    yield raw
    yield marker.encode("utf-16-le")
    yield marker.encode("utf-16-be")
    for n in range(3):
        # Match even when the marker starts inside a base64 triplet.
        data = bytes(n) + raw
        part = base64.b64encode(data)[(8*n+5)//6:len(data)*8//6]
        if part:
            yield part
            yield part.translate(bytes.maketrans(b"+/", b"-_"))
    for quote in (urllib.parse.quote, urllib.parse.quote_plus):
        yield quote(marker, safe="").encode()


def contents(data, depth=0):
    yield data
    if depth >= 4:
        return
    stream = io.BytesIO(data)
    if data.startswith(b"\x1f\x8b"):
        yield from contents(gzip.decompress(data), depth+1)
    elif zipfile.is_zipfile(stream):
        with zipfile.ZipFile(stream) as archive:
            for name in archive.namelist():
                yield from contents(archive.read(name), depth+1)


def scan(markers, roots):
    patterns = [set(variants(m)) for m in markers]
    status = 0
    for root in roots:
        for path in root.rglob("*") if root.is_dir() else [root]:
            if path.is_symlink() or path.is_dir():
                continue
            try:
                for data in contents(path.read_bytes()):
                    for index, forms in enumerate(patterns):
                        if any(pattern in data for pattern in forms):
                            print(f"marker {index+1} found in {path}")
                            status = max(status, 1)
            except (OSError, EOFError, zipfile.BadZipFile):
                print(f"incomplete scan of {path}")
                status = 2
    return status


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("marker")
    parser.add_argument("--also", action="append", default=[])
    parser.add_argument("roots", nargs="+", type=pathlib.Path)
    args = parser.parse_args()
    raise SystemExit(scan([args.marker, *args.also], args.roots))
