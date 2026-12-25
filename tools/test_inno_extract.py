"""Tests of inno_extract.py with small installers that are built here.

Run: python3 -m unittest discover -s tools

The vendor installers are not part of the repository, so every input is made
up. The record layouts are written out below from Inno Setup's Struct.pas and
do not use the parser's own tables, so that a wrong field in the parser is
noticed. Only the standard library is needed.
"""
import bz2
import contextlib
import hashlib
import io
import lzma
import random
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest import mock

import inno_extract

EXTERNAL = 0xFFFFFFFF
# Where Installer.build() puts the setup header: a stub and the loader table.
HEADER_OFFSET = 64 + 40
MIB = 1024 * 1024


# ---------- building an installer ----------

def lzma1_filter():
    return [{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 16, "lc": 3, "lp": 0, "pb": 2}]


def lzma1(data):
    raw = lzma.compress(data, lzma.FORMAT_RAW, filters=lzma1_filter())
    return struct.pack("<BI", 3 + 9 * (0 + 5 * 2), 1 << 16) + raw


def lzma2(data):
    # Dictionary property 8 is 64 KiB.
    filters = [{"id": lzma.FILTER_LZMA2, "dict_size": 1 << 16}]
    return b"\x08" + lzma.compress(data, lzma.FORMAT_RAW, filters=filters)


# TSetupCompressMethod, in order.
METHODS = {"stored": (0, bytes), "zlib": (1, zlib.compress), "bzip2": (2, bz2.compress),
           "lzma1": (3, lzma1), "lzma2": (4, lzma2)}


def block_stream(data, compress=True):
    """A setup block: its own CRC, then 4 KiB pieces with a CRC each."""
    payload = lzma1(data) if compress else data
    body = b""
    for i in range(0, len(payload), 4096):
        piece = payload[i:i + 4096]
        body += struct.pack("<I", zlib.crc32(piece)) + piece
    head = struct.pack("<IB", len(body), compress)
    return struct.pack("<I", zlib.crc32(head)) + head + body


def encode_calls(data):
    """Inno's TransformCallInstructions with Encode=True, byte by byte."""
    out = bytearray()
    for start in range(0, len(data), 0x10000):
        block = bytearray(data[start:start + 0x10000])
        i = 0
        while i < len(block) - 4:
            if block[i] not in (0xE8, 0xE9):
                i += 1
                continue
            i += 1
            if block[i + 3] in (0x00, 0xFF):
                rel = block[i] | block[i + 1] << 8 | block[i + 2] << 16
                if rel & 0x800000:
                    block[i + 3] ^= 0xFF
                rel += start + i + 4
                block[i:i + 3] = bytes([rel & 0xFF, rel >> 8 & 0xFF, rel >> 16 & 0xFF])
            i += 4
        out += block
    return bytes(out)


class Installer:
    """Files, data entries and chunks of an installer to build.

    `version` is (5, 5, 7) without and (6, 0, 0) with Unicode text, the two
    versions the extractor supports.
    """

    def __init__(self, version=(5, 5, 7), method="lzma1"):
        self.version = version
        self.method = method
        self.version_field = None
        self.files = []  # (destination, location)
        self.entries = []  # TSetupFileLocationEntry records
        self.chunks = b""

    def chunk(self, content, method=None, damage=lambda stored: stored):
        """Add a chunk; returns the start and size that its entries name."""
        packed = METHODS[method or self.method][1](content)
        start = len(self.chunks)
        self.chunks += damage(b"zlb\x1a" + packed)
        return start, len(packed)

    def entry(self, place, content, suboffset=0, sha1=None, size=None, calls=False,
              compressed=None, encrypted=False, slices=(0, 0)):
        """Add a data entry; returns its location number."""
        if compressed is None:
            compressed = self.method != "stored"
        flags = calls << 4 | encrypted << 6 | compressed << 7
        self.entries.append(
            struct.pack("<III", slices[0], slices[1], place[0])
            + struct.pack("<QQQ", suboffset, len(content) if size is None else size, place[1])
            + (hashlib.sha1(content).digest() if sha1 is None else sha1)
            + bytes(8)  # time stamp
            + bytes(8)  # file version
            + struct.pack("<H", flags))
        return len(self.entries) - 1

    def file(self, dest, location):
        self.files.append((dest, location))

    def add(self, dest, content, **options):
        """One file in a chunk of its own."""
        location = self.entry(self.chunk(content), content, **options)
        self.file(dest, location)
        return location

    def text(self, value):
        raw = value if isinstance(value, bytes) else value.encode(
            "utf-16-le" if self.version >= (6, 0, 0) else "cp1252")
        return struct.pack("<I", len(raw)) + raw

    def header(self):
        new = self.version >= (6, 0, 0)
        ansi_text = struct.pack("<I", 0)  # license, info before, info after, compiled code
        head = self.text("Test") + self.text("") * (29 if new else 27) + ansi_text * 4
        if not new:
            head += bytes(32)  # lead bytes
        # Languages, messages, permissions, types, components, tasks, then
        # directories, files and data entries, then seven other tables.
        head += struct.pack("<16I", *[0] * 7, len(self.files), len(self.entries), *[0] * 7)
        head += bytes(20)  # Windows versions
        head += bytes(8)  # back colours
        if new:
            head += bytes(9)  # wizard style and size
        head += bytes(1 + 20 + 8 + 8 + 4)  # image format, password, salt, disk space, slices
        head += bytes(3)  # uninstall log, directory warning, privileges
        if new:
            head += bytes(1)  # privilege overrides
        head += bytes(2)  # language dialog and detection
        head += bytes([METHODS[self.method][0]])
        head += bytes(2 + 2 + 8 + 6)  # architectures, disabled pages, display size, options
        for dest, location in self.files:
            head += self.text("") + self.text(dest) + self.text("") * 8
            head += bytes(20)  # Windows versions
            head += struct.pack("<II", location, 0) + bytes(8)  # attributes, external size
            head += bytes(2 + 4 + 1)  # permissions, options, type
        head += struct.pack("<II", 0, 0)  # no wizard images
        if self.method in ("zlib", "bzip2"):
            head += struct.pack("<I", 0)  # decompression DLL
        return head

    def build(self, header=None):
        name = self.version_field
        if name is None:
            name = b"Inno Setup Setup Data (%d.%d.%d)" % self.version
            if self.version >= (6, 0, 0):
                name += b" (u)"
        setup = name.ljust(64, b"\0")
        setup += block_stream(self.header() if header is None else header)
        setup += block_stream(b"".join(self.entries), compress=False)
        stub = b"MZ" + bytes(62)
        table = bytes.fromhex("72446c507453cde6d77b0b2a") + struct.pack(
            "<7I", 1, 0, 0, 0, 0, HEADER_OFFSET, HEADER_OFFSET + len(setup))
        return stub + table + setup + self.chunks


class Result:
    def __init__(self, status, stdout, stderr, out):
        self.status = status
        self.stdout = stdout
        self.stderr = stderr
        self.exists = out.exists()
        self.files = {p.relative_to(out).as_posix(): p.read_bytes()
                      for p in out.rglob("*") if p.is_file()}


class InnoTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.out = self.dir / "out"

    def extract(self, installer, *options):
        path = self.dir / "setup.exe"
        path.write_bytes(installer if isinstance(installer, bytes) else installer.build())
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = inno_extract.main([*options, str(path), str(self.out)])
        return Result(status, stdout.getvalue(), stderr.getvalue(), self.out)


# ---------- tests ----------

class Extraction(InnoTest):
    def test_every_version_and_compression(self):
        content = b"The quick brown fox. " * 500
        for version in ((5, 5, 7), (6, 0, 0)):
            for method in METHODS:
                with self.subTest(version=version, method=method):
                    self.out = self.dir / f"{version[0]}-{method}"
                    setup = Installer(version, method)
                    setup.add("{app}\\sub\\file.txt", content)
                    setup.add("{sys}\\caf\u00e9.dll", b"\xe9")
                    result = self.extract(setup)
                    self.assertEqual(result.status, 0, result.stderr)
                    self.assertEqual(result.files, {"app/sub/file.txt": content,
                                                    "sys/caf\u00e9.dll": b"\xe9"})
                    self.assertIn("wrote 2 files", result.stdout)

    def test_files_that_share_a_chunk(self):
        setup = Installer()
        place = setup.chunk(b"first" + b"second")
        # An entry may be stored after one that lies behind it in the chunk.
        setup.file("b", setup.entry(place, b"second", suboffset=5))
        setup.file("a", setup.entry(place, b"first"))
        setup.file("c", 0)
        self.assertEqual(self.extract(setup).files,
                         {"a": b"first", "b": b"second", "c": b"second"})

    def test_external_files_are_not_an_error(self):
        setup = Installer()
        setup.add("a", b"a")
        setup.file("{src}\\external", EXTERNAL)
        result = self.extract(setup)
        self.assertEqual((result.status, set(result.files)), (0, {"a"}))

    def test_call_instructions(self):
        code = bytearray(random.Random(1).randbytes(3 * 0x10000 - 100))
        for i in range(0, len(code) - 5, 37):
            code[i:i + 5] = bytes([0xE8 + i % 2]) + struct.pack("<i", (i * 7919) % 90000 - 45000)
        # Opcodes at the end of a block have no room for an address.
        code[0x10000 - 4:0x10000] = b"\xe8\xe8\xe8\xe8"
        code = bytes(code)
        encoded = encode_calls(code)
        self.assertNotEqual(encoded, code)
        self.assertEqual(inno_extract.undo_call_filter(encoded), code)
        setup = Installer()
        setup.file("a.exe", setup.entry(setup.chunk(encoded), code, calls=True))
        self.assertEqual(self.extract(setup).files, {"a.exe": code})

    def test_a_known_call(self):
        # E8 at offset 16; the address 0x100 is stored as 0x100 + 16 + 5.
        encoded = bytes(16) + b"\xe8\x15\x01\x00\x00" + bytes(8)
        decoded = bytes(16) + b"\xe8\x00\x01\x00\x00" + bytes(8)
        self.assertEqual(inno_extract.undo_call_filter(encoded), decoded)
        self.assertEqual(encode_calls(decoded), encoded)


class Damage(InnoTest):
    def ten_files(self, damage):
        setup = Installer()
        for i in range(10):
            content = b"%d" % i * 100
            place = setup.chunk(content, damage=damage if i == 1 else lambda stored: stored)
            setup.file(f"{i}.txt", setup.entry(place, content))
        return setup

    def test_a_damaged_chunk_does_not_stop_the_others(self):
        damages = {
            "magic": lambda stored: b"xlb\x1a" + stored[4:],
            "properties": lambda stored: stored[:4] + b"\xff" + stored[5:],
            "data": lambda stored: stored[:9] + b"\xff" * (len(stored) - 9),
        }
        for name, damage in damages.items():
            with self.subTest(name):
                self.out = self.dir / name
                result = self.extract(self.ten_files(damage))
                self.assertEqual(result.status, 1)
                self.assertEqual(set(result.files), {f"{i}.txt" for i in range(10) if i != 1})
                self.assertIn("error: '1.txt'", result.stderr)
                self.assertIn("wrote 9 files", result.stdout)

    def test_a_truncated_installer(self):
        setup = self.ten_files(lambda stored: stored).build()
        result = self.extract(setup[:-3])
        self.assertEqual(result.status, 1)
        self.assertEqual(len(result.files), 9)
        self.assertIn("error: '9.txt': chunk at", result.stderr)

    def test_a_chunk_shorter_than_its_file(self):
        setup = Installer()
        setup.file("a", setup.entry(setup.chunk(b"short"), b"short", size=100))
        result = self.extract(setup)
        self.assertEqual((result.status, result.files), (1, {}))
        self.assertIn("decompressed to 5 bytes", result.stderr)

    def test_a_wrong_checksum(self):
        setup = Installer()
        setup.add("bad", b"content", sha1=bytes(20))
        setup.add("good", b"content")
        result = self.extract(setup)
        self.assertEqual((result.status, set(result.files)), (1, {"good"}))
        self.assertIn("error: 'bad': sha1 mismatch", result.stderr)

    def test_a_location_outside_the_table(self):
        setup = Installer()
        setup.add("good", b"content")
        setup.file("{app}\\important.dll", 77)
        result = self.extract(setup)
        self.assertEqual((result.status, set(result.files)), (1, {"good"}))
        self.assertIn("error: '{app}\\\\important.dll': location 77", result.stderr)

    def test_encrypted_files_are_reported(self):
        setup = Installer()
        setup.add("secret", b"content", encrypted=True)
        result = self.extract(setup)
        self.assertEqual((result.status, result.files), (1, {}))

    def test_damaged_headers_are_refused(self):
        setup = Installer()
        setup.add("a", b"a")
        good = setup.build()
        block = HEADER_OFFSET + 64  # behind the version string
        for offset in (block, block + 4, block + 9, block + 13):
            with self.subTest(offset=offset - block):
                bad = bytearray(good)
                bad[offset] ^= 1
                result = self.extract(bytes(bad))
                self.assertEqual((result.status, result.exists), (2, False))
                self.assertIn("crc mismatch", result.stderr)
        self.assertIn("no Inno Setup loader magic", self.extract(b"MZ" + bytes(500)).stderr)

    def test_a_header_cut_anywhere_is_refused(self):
        for version in ((5, 5, 7), (6, 0, 0)):
            setup = Installer(version)
            setup.add("{app}\\a", b"a")
            header = setup.header()
            for size in range(len(header)):
                result = self.extract(setup.build(header[:size]))
                self.assertEqual((result.status, result.exists), (2, False), size)
            # One byte too many is just as wrong.
            self.assertEqual(self.extract(setup.build(header + b"\0")).status, 2)

    def test_a_count_larger_than_the_header(self):
        setup = Installer()
        header = setup.header()
        # The first of the 16 counts follows 28 + 4 texts and the lead bytes.
        counts = 32 * 4 + len("Test") + 32
        self.assertEqual(header[counts:counts + 64], bytes(64))
        for i in range(16):
            bad = bytearray(header)
            bad[counts + 4 * i:counts + 4 * i + 4] = b"\xff\xff\xff\x7f"
            result = self.extract(setup.build(bytes(bad)))
            self.assertEqual(result.status, 2)
            self.assertIn("exceeds the", result.stderr)

    def test_other_versions_need_force(self):
        setup = Installer()
        setup.add("a", b"a")
        setup.version_field = b"Inno Setup Setup Data (5.5.6)"
        result = self.extract(setup)
        self.assertEqual((result.status, result.exists), (2, False))
        self.assertIn("--force", result.stderr)
        setup.version_field = b"My Inno Setup"
        self.assertEqual(self.extract(setup, "--force").status, 2)

    def test_installers_of_several_files_are_refused(self):
        setup = Installer()
        setup.add("a", b"a", slices=(0, 1))
        result = self.extract(setup)
        self.assertEqual((result.status, result.exists), (2, False))
        self.assertIn("multi-slice", result.stderr)


class Limits(InnoTest):
    LIMITS = ("--max-chunk-mib", "1", "--max-total-mib", "2")

    def refused(self, setup, message):
        result = self.extract(setup, *self.LIMITS)
        self.assertEqual((result.status, result.exists), (2, False))
        self.assertIn(message, result.stderr)

    def test_one_chunk_with_many_names(self):
        setup = Installer()
        location = setup.add("0", bytes(MIB))
        setup.file("1", location)
        result = self.extract(setup, *self.LIMITS)
        self.assertEqual((result.status, len(result.files)), (0, 2))
        self.out = self.dir / "too-many"
        setup.file("2", location)
        self.refused(setup, "total extracted size 3145728")

    def test_overlapping_files_in_one_chunk(self):
        setup = Installer()
        content = bytes(MIB)
        place = setup.chunk(content)
        for i in range(3):
            size = MIB - i
            setup.file(str(i), setup.entry(place, content[:size], suboffset=i))
        self.refused(setup, "total extracted size")

    def test_a_large_chunk(self):
        setup = Installer()
        setup.add("small", b"small")
        setup.add("large", bytes(MIB + 1))
        self.refused(setup, "--max-chunk-mib")

    def test_many_chunks(self):
        setup = Installer()
        for i in range(3):
            setup.add(str(i), bytes(MIB))
        self.refused(setup, "total decompressed size")

    def test_a_header_that_expands_too_far(self):
        setup = Installer()
        with mock.patch.object(inno_extract, "MAX_HEADER_STREAM", 100):
            self.refused(setup, "expands beyond the 100-byte limit")


class Destinations(InnoTest):
    def test_paths_that_leave_the_folder_are_refused(self):
        bad = ["..\\evil", "{app}\\..\\..\\evil", "{..}\\evil", "/../evil", "{app}/{..}/evil",
               "C:..\\evil", ".", "", "{app}\\. .\\evil", "{app}\\evil.", "{app}\\evil ",
               "{app}\\a\nb", "{app}\\a\x7fb", "a\\" * 64 + "a", "a" * 256,
               "\\".join(["a" * 200] * 6)]
        setup = Installer()
        for i, dest in enumerate(bad):
            setup.add(dest, b"%d" % i)
        setup.add("{app}\\good", b"good")
        result = self.extract(setup)
        self.assertEqual((result.status, result.files), (1, {"app/good": b"good"}))
        self.assertIn(f"{len(bad)} file(s) failed", result.stderr)
        self.assertEqual({p.name for p in self.dir.iterdir()}, {"setup.exe", "out"})

    def test_names_windows_cannot_use_are_changed(self):
        names = {"{app}\\CON": "app/_CON", "{app}\\nul.txt": "app/_nul.txt",
                 "Com1 .log": "_Com1 .log", "{app}\\a:b?.txt": "app/a_b_.txt",
                 "C:\\Windows\\x": "Windows/x", "\\\\server\\share\\y": "server/share/y",
                 "\\".join(["d"] * 63 + ["deep"]): "d/" * 63 + "deep"}
        setup = Installer()
        for dest in names:
            setup.add(dest, dest.encode())
        result = self.extract(setup)
        self.assertEqual(result.status, 0, result.stderr)
        self.assertEqual(result.files, {name: dest.encode() for dest, name in names.items()})

    def test_colliding_names(self):
        setup = Installer()
        for dest, content in [("{app}\\a.txt", b"1"), ("{app}\\A.TXT", b"2"),
                              ("{app}\\a.txt", b"1"),  # the same file again
                              ("{app}\\a.txt", b"2"),  # the same as A.TXT
                              ("{app}\\a~4.txt", b"4"), ("{app}\\a.txt", b"3"),
                              ("{app}\\a.txt", b"5"), ("{app}\\a.txt", b"4"),
                              ("{app}\\.x", b"1"), ("{app}\\.X", b"2")]:
            setup.add(dest, content)
        result = self.extract(setup)
        self.assertEqual(result.status, 0, result.stderr)
        self.assertEqual(result.files, {
            "app/a.txt": b"1", "app/A~2.TXT": b"2", "app/a~4.txt": b"4", "app/a~3.txt": b"3",
            "app/a~5.txt": b"5", "app/.x": b"1", "app/.X~2": b"2"})
        self.assertIn("written as 'app/A~2.TXT'", result.stderr)

    def test_a_folder_and_a_file_with_one_name(self):
        setup = Installer()
        setup.add("dir\\file", b"1")
        setup.add("DIR", b"2")
        setup.add("dir~2\\file", b"3")
        result = self.extract(setup)
        self.assertEqual((result.status, result.files), (1, {"dir/file": b"1", "DIR~2": b"2"}))
        self.assertIn("'dir~2' is already a file", result.stderr)

    def test_many_colliding_names_take_linear_time(self):
        count = 400
        setup = Installer(method="stored")
        for i in range(count):
            setup.add("a.txt", b"%d" % i)
        keys = mock.Mock(side_effect=inno_extract.SafeWriter._key)
        with mock.patch.object(inno_extract.SafeWriter, "_key", staticmethod(keys)):
            result = self.extract(setup)
        self.assertEqual((result.status, len(result.files)), (0, count))
        self.assertEqual(result.files["a~400.txt"], b"399")
        self.assertLess(keys.call_count, 10 * count)

    def test_the_output_folder_must_be_new_or_empty(self):
        setup = Installer()
        setup.add("a", b"a")
        self.out.mkdir()
        (self.out / "mine").write_bytes(b"mine")
        result = self.extract(setup)
        self.assertEqual((result.status, result.files), (2, {"mine": b"mine"}))
        (self.out / "mine").unlink()
        self.assertEqual(self.extract(setup).files, {"a": b"a"})

    @unittest.skipIf(sys.platform == "win32", "needs symbolic links")
    def test_links_are_not_followed(self):
        setup = Installer()
        setup.add("a", b"a")
        target = self.dir / "target"
        target.mkdir()
        self.out.symlink_to(target)
        self.assertEqual(self.extract(setup).status, 2)
        self.assertEqual(list(target.iterdir()), [])
        # A link that appears inside the folder while files are written.
        root = self.dir / "root"
        for dir_fd in (True, False):
            with mock.patch.object(inno_extract.SafeWriter, "_DIR_FD", dir_fd):
                writer = inno_extract.SafeWriter(root)
                (root / "sub").symlink_to(target)
                (root / "file").symlink_to(target / "file")
                for dest in ("sub\\a", "file"):
                    with self.assertRaises((inno_extract.InnoError, OSError)):
                        writer.write(dest, b"a")
                writer.close()
            self.assertEqual(list(target.iterdir()), [])
            (root / "sub").unlink()
            (root / "file").unlink()

    def test_writing_without_directory_handles(self):
        # The code path for Windows, where os.open has no dir_fd.
        setup = Installer()
        setup.add("{app}\\sub\\a", b"a")
        setup.add("{app}\\sub\\b", b"b")
        with mock.patch.object(inno_extract.SafeWriter, "_DIR_FD", False):
            self.assertEqual(self.extract(setup).files, {"app/sub/a": b"a", "app/sub/b": b"b"})


class TerminalOutput(InnoTest):
    def test_control_characters_are_escaped(self):
        setup = Installer()
        setup.version_field = b"\x1b]0;PWNED\x07\x1b[2J\x9b\xe9 (5.5.7)"
        setup.add("a", b"1")
        # 81 is not defined in code page 1252, so these names are read as Latin-1.
        setup.add(b"\x81\x9b31mX", b"2")
        setup.add(b"\x1b[2J", b"3")
        result = self.extract(setup)
        self.assertEqual((result.status, set(result.files)), (1, {"a"}))
        printed = result.stdout + result.stderr
        self.assertTrue(printed.replace("\n", "").isprintable(), ascii(printed))
        self.assertIn("\\x1b]0;PWNED", result.stdout)

    def test_a_terminal_without_the_characters(self):
        setup = Installer((6, 0, 0))
        setup.add("\u6f22", b"1")
        setup.add("\u6f22", b"2")
        path = self.dir / "setup.exe"
        path.write_bytes(setup.build())
        streams = [io.TextIOWrapper(io.BytesIO(), encoding="ascii") for _ in range(2)]
        with contextlib.redirect_stdout(streams[0]), contextlib.redirect_stderr(streams[1]):
            status = inno_extract.main([str(path), str(self.out)])
            streams[1].flush()
        self.assertEqual(status, 0)
        self.assertIn(b"\\u6f22~2", streams[1].buffer.getvalue())


if __name__ == "__main__":
    unittest.main()
