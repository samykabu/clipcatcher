"""Exercise the marker scanner using disposable files and no real profile."""
import base64
import contextlib
import gzip
import io
import tempfile
import unittest
import urllib.parse
import zipfile
from pathlib import Path

from leak_scan import scan


class ScanTests(unittest.TestCase):
    def test_encoded_and_nested_markers(self):
        marker = "unique-test-marker / اختبار + 782342"
        raw = marker.encode()
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            root = Path(tmp)
            path = root / "sample.db-wal"
            for data in [
                raw,
                marker.encode("utf-16-le"),
                marker.encode("utf-16-be"),
                urllib.parse.quote_plus(marker).encode(),
                urllib.parse.quote(marker, safe="").encode(),
                *(base64.b64encode(b"x" * n + raw + b"end") for n in range(3)),
            ]:
                with self.subTest(size=len(data)):
                    path.write_bytes(data)
                    self.assertEqual(scan([marker], [root]), 1)
            with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
                archive.writestr("inside.gz", gzip.compress(raw))
            self.assertEqual(scan(["unrelated", marker], [root]), 1)
            self.assertEqual(scan(["unrelated"], [root]), 0)
            path.unlink()
            self.assertEqual(scan([marker], [path]), 2)


if __name__ == "__main__":
    unittest.main()
