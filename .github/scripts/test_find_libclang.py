import pathlib
import subprocess
import tempfile
import unittest
from unittest import mock

import find_libclang as finder


class LibclangSetup(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.env = pathlib.Path(self.temporary.name) / "github_env"
        self.env.write_text("EXISTING=value\n")

    @mock.patch.object(finder.subprocess, "run")
    @mock.patch.object(finder, "find_libclang", return_value="/usr/lib/llvm-21/lib/libclang.so.1")
    def test_usable_runtime_skips_apt_and_exports_full_path(self, find, run):
        finder.prepare("/installer.py", self.env)
        run.assert_not_called()
        self.assertEqual(self.env.read_text(), "EXISTING=value\nLIBCLANG_PATH=/usr/lib/llvm-21/lib/libclang.so.1\n")

    @mock.patch.object(finder.subprocess, "run")
    @mock.patch.object(finder, "find_libclang", side_effect=[None, "/usr/lib/libclang.so"])
    def test_missing_runtime_installs_then_rechecks(self, find, run):
        finder.prepare("/installer.py", self.env)
        run.assert_called_once_with(["sudo", "python3", "/installer.py", "libclang-dev"], check=True)
        self.assertEqual(find.call_count, 2)
        self.assertIn("LIBCLANG_PATH=/usr/lib/libclang.so\n", self.env.read_text())

    @mock.patch.object(finder.subprocess, "run")
    @mock.patch.object(finder, "find_libclang", return_value=None)
    def test_install_failure_and_missing_library_fail_closed(self, find, run):
        run.side_effect = subprocess.CalledProcessError(100, "apt-get")
        with self.assertRaises(subprocess.CalledProcessError):
            finder.prepare("/installer.py", self.env)
        run.side_effect = None
        with self.assertRaisesRegex(RuntimeError, "did not provide a usable"):
            finder.prepare("/installer.py", self.env)
        self.assertEqual(self.env.read_text(), "EXISTING=value\n")

    @mock.patch.object(finder, "usable", side_effect=[False, True])
    @mock.patch.object(finder.glob, "glob", return_value=["/lib/libclang.so.1", "/lib/libclang.so.2"])
    def test_broken_candidate_is_skipped(self, glob, usable):
        self.assertEqual(finder.find_libclang(), "/lib/libclang.so.1")
        self.assertEqual(usable.call_count, 2)

    def test_non_library_is_rejected(self):
        path = pathlib.Path(self.temporary.name) / "libclang.so.1"
        path.write_text("not an ELF library")
        self.assertFalse(finder.usable(str(path)))


if __name__ == "__main__":
    unittest.main()
