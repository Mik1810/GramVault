"""Synthetic ZIP fixtures only: no native executables or account data."""
import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

from verify_ci_bundle import InvalidBundle, verify


class BundleTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "fixture.zip"
        self.lock = {"tdlib": {"revision": "a" * 40}, "vcpkg": {"revision": "b" * 40},
                     "architecture": "x64", "configuration": "Release"}
        self.files = {".local/tdlib/bin/" + name: ("fixture:" + name).encode()
                      for name in ("tdjson.dll", "runtime.dll", "gramvault-cli.exe", "gramvault-tdlib-smoke.exe")}
        self.files.update({".local/tdlib/licenses/" + name + ".txt": b"fixture notice"
                           for name in ("TDLib", "openssl", "gperf", "zlib")})

        def entries(suffix):
            return [{"name": Path(path).name, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
                    for path, data in self.files.items() if path.endswith(suffix)]

        native = {"format_version": 1, "tdlib_revision": "a" * 40, "vcpkg_revision": "b" * 40,
                  "architecture": "x64", "configuration": "Release", "files": entries(".dll")}
        tools = {"format_version": 1, "head_revision": "c" * 40, "source_revision": "d" * 40,
                 "workflow_run_id": "42", "files": entries(".exe")}
        self.files["native/artifacts.windows-x64.json"] = json.dumps(native).encode()
        self.files[".local/tdlib/tools.windows-x64.json"] = json.dumps(tools).encode()

    def pack(self, files=None):
        with zipfile.ZipFile(self.path, "w") as archive:
            for name, data in (self.files if files is None else files).items():
                archive.writestr(name, data)
        return hashlib.sha256(self.path.read_bytes()).hexdigest()

    def check(self, digest, head="c" * 40, run="42"):
        return verify(self.path, digest, head, run, self.lock)

    def test_complete_bundle_is_checked_without_extraction(self):
        result = self.check(self.pack())
        self.assertEqual(result["dll_count"], 2)
        self.assertFalse(result["extracted"])
        self.assertEqual(list(Path(self.directory.name).iterdir()), [self.path])

    def test_wrong_artifact_digest_commit_or_run_is_rejected(self):
        digest = self.pack()
        for args in (("0" * 64,), (digest, "e" * 40), (digest, "c" * 40, "43")):
            with self.subTest(args=args), self.assertRaises(InvalidBundle):
                self.check(*args)

    def test_missing_or_changed_binary_and_private_extra_file_are_rejected(self):
        for change in ("missing", "changed", "private"):
            files = copy.copy(self.files)
            if change == "missing":
                del files[".local/tdlib/bin/gramvault-cli.exe"]
            elif change == "changed":
                files[".local/tdlib/bin/tdjson.dll"] += b"corrupted"
            else:
                files[".env"] = b"synthetic-private-fixture"
            with self.subTest(change=change), self.assertRaises(InvalidBundle):
                self.check(self.pack(files))

    def test_unsafe_zip_paths_and_windows_case_collisions_are_rejected(self):
        for path in ("../outside", "C:/outside", ".local\\outside", ".local/tdlib/bin/TDJSON.dll"):
            files = {**self.files, path: b"fixture"}
            with self.subTest(path=path), self.assertRaises(InvalidBundle):
                self.check(self.pack(files))

    def test_wrong_native_revision_is_rejected(self):
        self.lock["tdlib"]["revision"] = "e" * 40
        with self.assertRaises(InvalidBundle):
            self.check(self.pack())


if __name__ == "__main__":
    unittest.main()
