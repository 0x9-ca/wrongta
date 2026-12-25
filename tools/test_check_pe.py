"""Tests of check_pe.py with small PE files that are built here.

Run: python3 -m unittest discover -s tools
"""
import contextlib
import io
import struct
import tempfile
import unittest
from pathlib import Path

import check_pe

ADDRESS = 0x1000  # of the only section
RAW = 0x400
MANIFEST = """<?xml version="1.0"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="%s" uiAccess="false"/>
</requestedPrivileges></security></trustInfo></assembly>"""


def padded(data):
    return data + bytes(-len(data) % 4)


def version_block(**strings):
    """VS_VERSIONINFO as Microsoft documents it."""
    def node(key, text, value_length, value, *children):
        body = padded(bytes(6) + key.encode("utf-16-le") + b"\0\0") + value
        for child in children:
            body = padded(body) + child
        return struct.pack("<HHH", len(body), value_length, text) + body[6:]

    texts = [node(key, 1, len(text) + 1, (text + "\0").encode("utf-16-le"))
             for key, text in strings.items()]
    return node("VS_VERSION_INFO", 0, 52, bytes(52),
                node("VarFileInfo", 1, 0, b"", node("Translation", 0, 4, bytes(4))),
                node("StringFileInfo", 1, 0, b"", node("040904B0", 1, 0, b"", *texts)))


class Pe:
    """A PE file that passes every check until a test changes it."""

    def __init__(self, arch="x64"):
        self.machine = {"x86": 0x14C, "x64": 0x8664, "arm64": 0xAA64}[arch]
        self.plus = arch != "x86"
        self.subsystem = 3
        self.characteristics = 0xC160 if self.plus else 0xC140
        self.load_flags = 0x800
        self.imports = ["KERNEL32.dll", "api-ms-win-core-synch-l1-2-0.dll"]
        self.exports = []
        self.delayed = False
        self.resources = {24: (MANIFEST % "asInvoker").encode(),
                          16: version_block(FileVersion="1.2.3", ProductVersion="1.2.3")}

    def build(self):
        section = bytearray(16)
        directories = [(0, 0)] * 16

        def put(data):
            section.extend(bytes(-len(section) % 4))
            section.extend(data)
            return ADDRESS + len(section) - len(data)

        names = [put(name.encode() + b"\0") for name in self.imports]
        table = b"".join(struct.pack("<5I", 0, 0, 0, name, 0) for name in names) + bytes(20)
        directories[1] = (put(table), len(table))
        if self.exports:
            names = [put(name.encode() + b"\0") for name in self.exports]
            pointers = put(struct.pack(f"<{len(names)}I", *names))
            directories[0] = (put(struct.pack("<10I", 0, 0, 0, 0, 1, len(names), len(names),
                                              0, pointers, 0)), 40)
        if self.load_flags is not None:
            offset = 0x4E if self.plus else 0x36
            directories[10] = (put(bytes(offset) + struct.pack("<H", self.load_flags) + bytes(64)), 64)
        if self.delayed:
            directories[13] = (put(bytes(64)), 64)
        if self.resources:
            # Three levels of tables: type, id, language.
            data = [(put(block), len(block)) for block in self.resources.values()]
            count = len(data)
            root_size, table_size = 16 + 8 * count, 24
            root = struct.pack("<3I2H", 0, 0, 0, 0, count)
            tables = leaves = b""
            for i, kind in enumerate(self.resources):
                ids = root_size + 2 * table_size * i
                leaf = root_size + 2 * table_size * count + 16 * i
                root += struct.pack("<II", kind, 0x80000000 | ids)
                tables += struct.pack("<3I2HII", 0, 0, 0, 0, 1, 1, 0x80000000 | ids + table_size)
                tables += struct.pack("<3I2HII", 0, 0, 0, 0, 1, 0x409, leaf)
                leaves += struct.pack("<4I", *data[i], 0, 0)
            directories[2] = (put(root + tables + leaves), 1)

        optional = bytearray(112 if self.plus else 96)
        struct.pack_into("<H", optional, 0, 0x20B if self.plus else 0x10B)
        struct.pack_into("<HH", optional, 68, self.subsystem, self.characteristics)
        for directory in directories:
            optional += struct.pack("<II", *directory)
        head = b"MZ" + bytes(0x3A) + struct.pack("<I", 0x40)
        head += b"PE\0\0" + struct.pack("<HHIIIHH", self.machine, 1, 0, 0, 0, len(optional), 0)
        head += optional
        head += struct.pack("<8sIIII", b".rdata", len(section), ADDRESS, len(section), RAW) + bytes(16)
        return head.ljust(RAW, b"\0") + section


class CheckPe(unittest.TestCase):
    def problems(self, pe, name="wrongta-tool.exe", arch="x64", version="1.2.3"):
        data = pe if isinstance(pe, bytes) else pe.build()
        return check_pe.check(name, data, arch, version)[1]

    def assert_problem(self, text, *args, **kwargs):
        problems = self.problems(*args, **kwargs)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(text, problems[0])

    def test_good_files_pass(self):
        for arch in check_pe.MACHINES:
            with self.subTest(arch):
                tool = Pe(arch)
                self.assertEqual(self.problems(tool, arch=arch), [])
                gui = Pe(arch)
                gui.subsystem = 2
                self.assertEqual(self.problems(gui, "wrongta-gui.exe", arch), [])
                dll = Pe(arch)
                dll.exports = ["DllCanUnloadNow", "DllGetClassObject"]
                dll.resources = {}
                self.assertEqual(self.problems(dll, "wrongta_ui.dll", arch), [])

    def test_a_file_for_another_processor(self):
        self.assert_problem("expected 0xaa64", Pe("x64"), arch="arm64")
        self.assert_problem("expected 0x8664", Pe("arm64"), arch="x64")

    def test_missing_hardening(self):
        for bit, text in ((0x20, "HIGHENTROPYVA"), (0x40, "DYNAMICBASE"), (0x100, "NXCOMPAT"),
                          (0x4000, "Control Flow Guard")):
            pe = Pe()
            pe.characteristics &= ~bit
            self.assert_problem(text, pe)
        for flags in (None, 0, 0x200):
            for arch in ("x64", "x86"):
                pe = Pe(arch)
                pe.load_flags = flags
                self.assert_problem("DependentLoadFlags", pe, arch=arch)

    def test_imports(self):
        for name in ("VCRUNTIME140.dll", "vcruntime140_1.dll", "MSVCP140.dll", "ucrtbase.dll",
                     "api-ms-win-crt-heap-l1-1-0.dll", "libgcc_s_seh-1.dll"):
            pe = Pe()
            pe.imports.append(name)
            self.assert_problem(name, pe)
        pe = Pe()
        pe.delayed = True
        self.assert_problem("delayed", pe)

    def test_subsystem(self):
        self.assert_problem("subsystem is 3", Pe(), "wrongta-gui.exe")

    def test_exports(self):
        for exports in ([], ["DllGetClassObject"], ["_DllGetClassObject@12", "_DllCanUnloadNow@0"],
                        ["DllCanUnloadNow", "DllGetClassObject", "DllMain"]):
            pe = Pe()
            pe.exports = exports
            self.assert_problem("exports", pe, "wrongta_ui.dll")

    def test_manifest(self):
        for manifest, text in ((None, "asks for None"),
                               (MANIFEST % "requireAdministrator", "requireAdministrator"),
                               ("<assembly/>", "asks for None"),
                               ("<assembly>", "cannot be read")):
            pe = Pe()
            del pe.resources[24]
            if manifest:
                pe.resources[24] = manifest.encode()
            self.assert_problem(text, pe)

    def test_version(self):
        self.assertEqual(len(self.problems(Pe(), version="1.2.4")), 2)
        pe = Pe()
        pe.resources[16] = version_block(FileVersion="1.2.3")
        self.assert_problem("ProductVersion is None", pe)
        for damaged in (pe.resources[16][:-20],
                        struct.pack("<HHH", 20, 0, 1) + b"A" * 14):  # a name without an end
            pe.resources[16] = damaged
            self.assert_problem("damaged", pe)

    def test_unreadable_files(self):
        good = Pe().build()
        for data in (b"", b"MZ", b"MZ" + bytes(100), good[:0x60], good[:RAW + 40]):
            self.assert_problem("cannot be read", data)

    def test_the_program(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "wrongta-tool.exe"
            path.write_bytes(Pe().build())
            for arch, status in (("x64", 0), ("x86", 1)):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    result = check_pe.main(["--arch", arch, "--version", "1.2.3", str(path)])
                self.assertEqual(result, status)
                self.assertEqual("::error file=" in out.getvalue(), status == 1)


if __name__ == "__main__":
    unittest.main()
