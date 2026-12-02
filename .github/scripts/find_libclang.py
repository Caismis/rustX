"""Find a loadable libclang runtime accepted by the locked clang-sys."""

import ctypes
import glob
import re
import subprocess
import sys
from pathlib import Path


class CXString(ctypes.Structure):
    _fields_ = [("data", ctypes.c_void_p), ("private_flags", ctypes.c_uint)]


class CXUnsavedFile(ctypes.Structure):
    _fields_ = [
        ("filename", ctypes.c_char_p),
        ("contents", ctypes.c_char_p),
        ("length", ctypes.c_ulong),
    ]


def usable(path, arguments=()):
    try:
        library = ctypes.CDLL(path)
        library.clang_getClangVersion.restype = CXString
        library.clang_getCString.argtypes = [CXString]
        library.clang_getCString.restype = ctypes.c_char_p
        library.clang_disposeString.argtypes = [CXString]
        version = library.clang_getClangVersion()
        try:
            text = library.clang_getCString(version) or b""
            match = re.search(rb"\bclang version\s+(\d+)", text)
        finally:
            library.clang_disposeString(version)
        # The workspace's bindgen enables clang-sys's clang_11_0 API.
        if not match or int(match.group(1)) < 11:
            return False
        library.clang_createIndex.argtypes = [ctypes.c_int, ctypes.c_int]
        library.clang_createIndex.restype = ctypes.c_void_p
        library.clang_disposeIndex.argtypes = [ctypes.c_void_p]
        library.clang_parseTranslationUnit2.argtypes = [
            ctypes.c_void_p, ctypes.c_char_p, ctypes.POINTER(ctypes.c_char_p),
            ctypes.c_int, ctypes.POINTER(CXUnsavedFile), ctypes.c_uint,
            ctypes.c_uint, ctypes.POINTER(ctypes.c_void_p),
        ]
        library.clang_parseTranslationUnit2.restype = ctypes.c_int
        library.clang_disposeTranslationUnit.argtypes = [ctypes.c_void_p]
        library.clang_getNumDiagnostics.argtypes = [ctypes.c_void_p]
        library.clang_getNumDiagnostics.restype = ctypes.c_uint
        library.clang_getDiagnostic.argtypes = [ctypes.c_void_p, ctypes.c_uint]
        library.clang_getDiagnostic.restype = ctypes.c_void_p
        library.clang_getDiagnosticSeverity.argtypes = [ctypes.c_void_p]
        library.clang_getDiagnosticSeverity.restype = ctypes.c_int
        library.clang_disposeDiagnostic.argtypes = [ctypes.c_void_p]
        index = library.clang_createIndex(0, 0)
        if not index:
            return False
        try:
            # sqlite3.h requires the Clang resource header defining va_list.
            contents = b"#include <stdarg.h>\ntypedef va_list rustx_probe;\n"
            unsaved = CXUnsavedFile(b"rustx_probe.c", contents, len(contents))
            unit = ctypes.c_void_p()
            args = (ctypes.c_char_p * len(arguments))(*arguments)
            result = library.clang_parseTranslationUnit2(
                index, unsaved.filename, args, len(arguments), ctypes.byref(unsaved), 1, 0,
                ctypes.byref(unit),
            )
            if not unit.value:
                return False
            try:
                if result != 0:
                    return False
                for position in range(library.clang_getNumDiagnostics(unit)):
                    diagnostic = library.clang_getDiagnostic(unit, position)
                    try:
                        # CXDiagnostic_Error and CXDiagnostic_Fatal are 3 and 4.
                        if library.clang_getDiagnosticSeverity(diagnostic) >= 3:
                            return False
                    finally:
                        library.clang_disposeDiagnostic(diagnostic)
                return True
            finally:
                library.clang_disposeTranslationUnit(unit)
        finally:
            library.clang_disposeIndex(index)
    except (OSError, AttributeError, ValueError):
        return False


def find_libclang():
    # clang-sys runtime lookup accepts these exact versioned filename patterns.
    directories = ("/usr/lib/llvm-*/lib", "/usr/lib/*-linux-gnu", "/lib/*-linux-gnu")
    names = ("libclang.so", "libclang-*.so", "libclang.so.*", "libclang-*.so.*")
    for directory in directories:
        for name in names:
            for path in sorted(glob.glob(f"{directory}/{name}"), reverse=True):
                if usable(path):
                    return path
    return None


def prepare(apt_installer, github_env):
    selected = find_libclang()
    if selected is None:
        print("No usable libclang found; installing libclang-dev")
        subprocess.run(["sudo", "python3", apt_installer, "libclang-dev"], check=True)
        selected = find_libclang()
        if selected is None:
            raise RuntimeError("libclang-dev did not provide a usable libclang runtime")
    print(f"Using libclang: {selected}")
    with Path(github_env).open("a", encoding="utf-8") as output:
        output.write(f"LIBCLANG_PATH={selected}\n")


if __name__ == "__main__":
    prepare(sys.argv[1], sys.argv[2])
