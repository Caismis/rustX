import ctypes
import pathlib
import sys
from types import SimpleNamespace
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

    def test_translation_unit_errors_are_rejected_and_disposed(self):
        library = SimpleNamespace()
        names = (
            "clang_getClangVersion", "clang_getCString", "clang_disposeString",
            "clang_createIndex", "clang_disposeIndex", "clang_parseTranslationUnit2",
            "clang_disposeTranslationUnit", "clang_getNumDiagnostics",
            "clang_getDiagnostic", "clang_getDiagnosticSeverity", "clang_disposeDiagnostic",
        )
        for name in names:
            setattr(library, name, mock.Mock())
        library.clang_getCString.return_value = b"clang version 19.0.0"
        library.clang_createIndex.return_value = 1
        library.clang_getNumDiagnostics.return_value = 1
        library.clang_getDiagnostic.return_value = 2

        def parse(index, filename, args, count, unsaved, unsaved_count, options, unit):
            content = ctypes.cast(unsaved, ctypes.POINTER(finder.CXUnsavedFile)).contents.contents
            self.assertIn(b"#include <stdarg.h>", content)
            ctypes.cast(unit, ctypes.POINTER(ctypes.c_void_p))[0] = 3
            return 0  # libclang can return success while reporting a fatal diagnostic.

        library.clang_parseTranslationUnit2.side_effect = parse
        with mock.patch.object(finder.ctypes, "CDLL", return_value=library):
            for severity, expected in [(2, True), (3, False), (4, False)]:
                with self.subTest(severity=severity):
                    library.clang_getDiagnosticSeverity.return_value = severity
                    self.assertEqual(finder.usable("/lib/libclang.so.1"), expected)
        self.assertEqual(library.clang_disposeTranslationUnit.call_count, 3)
        self.assertEqual(library.clang_disposeDiagnostic.call_count, 3)
        self.assertEqual(library.clang_disposeIndex.call_count, 3)

    @unittest.skipUnless(sys.platform.startswith("linux"), "requires Linux libclang")
    def test_real_library_requires_standard_headers(self):
        path = finder.find_libclang()
        if path is None:
            self.skipTest("no usable system libclang with resource headers")
        self.assertTrue(finder.usable(path))
        # The same loadable library produces a translation unit, but its
        # stdarg.h diagnostic is fatal when all include directories are disabled.
        self.assertFalse(finder.usable(path, [b"-nostdinc"]))

    def test_non_library_is_rejected(self):
        path = pathlib.Path(self.temporary.name) / "libclang.so.1"
        path.write_text("not an ELF library")
        self.assertFalse(finder.usable(str(path)))


if __name__ == "__main__":
    unittest.main()
