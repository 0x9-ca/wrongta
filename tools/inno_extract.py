#!/usr/bin/env python3
"""
Minimal Inno Setup extractor written from the documented Inno Setup data
format (cross-checked against innoextract's public structure notes and the
Inno Setup 5.5.7 source records in Struct.pas).

Supported: Inno Setup 5.5.7 (ANSI) and 6.0.0 (Unicode) installers, which is
what the Rongta driver packages use. It parses the setup header, file and
directory tables and the compressed file-location table, then decompresses
and writes the embedded files. Other versions are refused unless --force is
given (the table layouts are version-specific and only these two have been
checked against real installers).

The installer is untrusted input. The extractor therefore:
  * validates every destination path component (after stripping Inno's
    "{app}"-style braces) and refuses traversal, control characters, empty
    or dot-only components, trailing dots/spaces and very long or deep
    paths; Windows device names (CON, NUL, COM1, LPT1, ...) are renamed with
    a leading underscore;
  * writes only into a new or empty output directory, never follows a
    symlink, junction or other reparse point, and never overwrites a file
    (colliding names, compared case-insensitively, get a "~N" suffix);
  * bounds every decompression (header streams, per-chunk and total) and the
    total size of the files to write, counted once for every name a file has.
    The chunk and total limits are checked before anything is written;
  * clamps the LZMA dictionary to the output it can actually need;
  * checks block CRCs, requires every chunk to decompress to the full size
    its files need, undoes Inno's x86 CALL/JMP transform, and verifies each
    file against the SHA-1/MD5/CRC32 stored in the installer. Files that
    fail are not written and the exit status is non-zero;
  * escapes text from the installer before printing it, so that it cannot
    control the terminal.

tools/test_inno_extract.py tests this with small installers it builds itself.

Usage: inno_extract.py [--force] [--max-chunk-mib N] [--max-total-mib N]
                       <installer.exe> [<output-dir>]

Requires Python 3.9+.

Exit status: 0 success, 1 some files failed verification or could not be
written, 2 the installer could not be parsed (or bad usage).
"""
import argparse
import bz2
import hashlib
import lzma
import os
import re
import stat
import struct
import sys
import unicodedata
import zlib
from pathlib import Path

MAGICS = [
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0x30, 0x32, 0x87, 0x65, 0x56, 0x78]),  # rDlPtS02
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0x30, 0x34, 0x87, 0x65, 0x56, 0x78]),  # rDlPtS04
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0x30, 0x35, 0x87, 0x65, 0x56, 0x78]),
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0x30, 0x36, 0x87, 0x65, 0x56, 0x78]),
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0x30, 0x37, 0x87, 0x65, 0x56, 0x78]),
    bytes([0x72, 0x44, 0x6C, 0x50, 0x74, 0x53, 0xCD, 0xE6, 0xD7, 0x7B, 0x0B, 0x2A]),
    bytes([0x6E, 0x53, 0x35, 0x57, 0x37, 0x64, 0x54, 0x83, 0xAA, 0x1B, 0x0F, 0x6A]),  # nS5W7dT
]

# Setup-data versions whose table layouts this script has been checked against.
SUPPORTED_VERSIONS = {(5, 5, 7), (6, 0, 0)}

MIB = 1024 * 1024
# Decompressed size cap for the setup header / data-entry block streams.
MAX_HEADER_STREAM = 64 * MIB
DEFAULT_MAX_CHUNK = 1024 * MIB
DEFAULT_MAX_TOTAL = 4096 * MIB
# Smallest dictionary liblzma accepts; larger dictionaries than the output we
# need are never useful to a decoder, so declared sizes are clamped.
LZMA_DICT_MIN = 4096
# Inno's TransformCallInstructions works on 64 KiB extraction buffers.
CALL_FILTER_BLOCK = 0x10000


class InnoError(Exception):
    """The installer is malformed, unsupported or exceeds a safety limit."""


class UnsafePath(InnoError):
    """A destination path from the installer cannot be written safely."""


class Reader:
    def __init__(self, data):
        self.b = data
        self.p = 0

    def remaining(self):
        return len(self.b) - self.p

    def read(self, n):
        if n < 0 or self.p + n > len(self.b):
            raise InnoError(f"truncated data: want {n} bytes at {self.p}, have {len(self.b) - self.p}")
        v = self.b[self.p:self.p + n]
        self.p += n
        return v

    def u8(self):
        return self.read(1)[0]

    def u16(self):
        return struct.unpack("<H", self.read(2))[0]

    def u32(self):
        return struct.unpack("<I", self.read(4))[0]

    def i32(self):
        return struct.unpack("<i", self.read(4))[0]

    def u64(self):
        return struct.unpack("<Q", self.read(8))[0]

    def i64(self):
        return struct.unpack("<q", self.read(8))[0]


def warn(msg):
    print("warning:", msg, file=sys.stderr)


def _error(dest, problem):
    # repr() also escapes control and direction characters in the name.
    print(f"error: {dest!r}: {problem}", file=sys.stderr)


# ---------- bounded decompression ----------

def _lzma1_filter(props, dict_size, limit):
    if props >= 9 * 5 * 5:
        raise InnoError(f"invalid LZMA1 properties byte {props:#x}")
    return [{"id": lzma.FILTER_LZMA1, "dict_size": min(dict_size, max(LZMA_DICT_MIN, limit)),
             "lc": props % 9, "lp": (props // 9) % 5, "pb": props // 45}]


def _lzma2_filter(prop, limit):
    if prop > 40:
        raise InnoError(f"invalid LZMA2 dictionary property {prop}")
    dict_size = 0xFFFFFFFF if prop == 40 else ((2 | (prop & 1)) << (prop // 2 + 11))
    return [{"id": lzma.FILTER_LZMA2, "dict_size": min(dict_size, max(LZMA_DICT_MIN, limit))}]


def bounded_decompress(codec, payload, limit, strict=True):
    """Decompress `payload` with exactly the declared `codec`.

    Never produces more than `limit` bytes. With `strict`, a stream that
    would expand beyond `limit` (a decompression bomb) raises InnoError;
    without it decoding simply stops at `limit` (callers that know exactly
    how many bytes they need). Corrupt streams raise InnoError. Streams with
    an end marker (zlib, bzip2, LZMA2) stop at it; a raw LZMA1 stream has
    none, so callers must check the returned length themselves.
    """
    payload = bytes(payload)
    want = limit + 1 if strict else limit
    if want <= 0:
        return b""  # zlib treats max_length=0 as "unlimited"
    try:
        if codec == "stored":
            out = payload[:want]
        elif codec == "zlib":
            out = zlib.decompressobj().decompress(payload, want)
        elif codec == "bzip2":
            out = bz2.BZ2Decompressor().decompress(payload, max_length=want)
        elif codec == "lzma1":
            if len(payload) < 5:
                raise InnoError("LZMA1 stream too short for its header")
            filt = _lzma1_filter(payload[0], struct.unpack("<I", payload[1:5])[0], limit)
            out = lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=filt).decompress(
                payload[5:], max_length=want)
        elif codec == "lzma2":
            if len(payload) < 1:
                raise InnoError("LZMA2 stream too short for its header")
            filt = _lzma2_filter(payload[0], limit)
            out = lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=filt).decompress(
                payload[1:], max_length=want)
        else:
            raise InnoError(f"unsupported compression {codec!r}")
    except (zlib.error, OSError, lzma.LZMAError, ValueError, MemoryError) as ex:
        raise InnoError(f"{codec} stream is corrupt: {ex}") from ex
    if len(out) > limit:
        raise InnoError(f"{codec} stream expands beyond the {limit}-byte limit")
    return out


# ---------- Inno's x86 CALL/JMP address transform ----------

_CALL_OPCODE = re.compile(rb"[\xe8\xe9]")


def undo_call_filter(data):
    """Inverse of Inno Setup 5.2.0+ TransformCallInstructions (Encode=False).

    Applied per 64 KiB block of the file; inside each block the relative
    24-bit address of an E8/E9 whose high byte is 00/FF was stored in
    absolute form, with the high byte toggled when bit 23 is set.
    """
    buf = bytearray(data)
    for start in range(0, len(buf), CALL_FILTER_BLOCK):
        size = min(CALL_FILTER_BLOCK, len(buf) - start) - 4
        i = 0
        while i < size:
            m = _CALL_OPCODE.search(buf, start + i, start + size)
            if m is None:
                break
            i = m.start() - start + 1
            p = start + i
            if buf[p + 3] in (0x00, 0xFF):
                addr = (start + i + 4) & 0xFFFFFF
                rel = (int.from_bytes(buf[p:p + 3], "little") - addr) & 0xFFFFFF
                if rel & 0x800000:
                    buf[p + 3] ^= 0xFF
                buf[p:p + 3] = rel.to_bytes(3, "little")
            i += 4
    return bytes(buf)


class Setup:
    def __init__(self, path, force=False):
        self.path = Path(path)
        self.data = self.path.read_bytes()
        self.force = force
        self.cp = 1252
        self.unicode = False
        self.V = (0, 0, 0, 0)
        self.setup_version = (0, 0, 0)
        self.compression_name = "lzma1"

    def ge(self, v):
        return self.V >= v

    # ---------- loader offsets ----------
    def find_offsets(self):
        for magic in MAGICS:
            pos = self.data.find(magic)
            if pos >= 0:
                break
        else:
            raise InnoError("no Inno Setup loader magic found")
        r = Reader(self.data)
        r.p = pos + 12
        r.u32()  # revision
        r.u32()  # checksum placeholder
        self.exe_offset = r.u32()
        self.exe_uncompressed_size = r.u32()
        self.exe_checksum = r.u32()
        self.header_offset = r.u32()
        self.data_offset = r.u32()
        if self.header_offset + 64 > len(self.data):
            raise InnoError(f"setup header offset {self.header_offset:#x} is outside the file")
        if self.data_offset > len(self.data):
            raise InnoError(f"setup data offset {self.data_offset:#x} is outside the file "
                            "(disk-spanning installers are not supported)")

    # ---------- block stream ----------
    def read_block_stream(self, pos):
        r = Reader(self.data)
        r.p = pos
        expect_crc = r.u32()
        stored_size = r.u32()
        compressed = r.u8()
        if zlib.crc32(struct.pack("<IB", stored_size, compressed)) & 0xFFFFFFFF != expect_crc:
            raise InnoError("block header crc mismatch")
        raw = r.read(stored_size)
        payload = bytearray()
        q = 0
        while q < len(raw):
            if len(raw) - q < 4:
                raise InnoError("block stream ends inside a chunk crc")
            crc = struct.unpack_from("<I", raw, q)[0]
            q += 4
            chunk = raw[q:q + 4096]
            q += len(chunk)
            if zlib.crc32(chunk) & 0xFFFFFFFF != crc:
                raise InnoError("block chunk crc mismatch")
            payload += chunk
        if not compressed:
            codec = "stored"
        elif self.setup_version < (4, 0, 9):
            codec = "zlib"
        else:
            # Block streams are always LZMA1 from 4.0.9 on, whatever the
            # file compression is; never guess another codec.
            codec = "lzma1"
        out = bounded_decompress(codec, payload, MAX_HEADER_STREAM)
        return out, pos + 9 + stored_size

    # ---------- primitive loaders ----------
    def string(self, r):
        n = r.u32()
        raw = r.read(n)
        if self.unicode:
            return raw.decode("utf-16-le", "replace")
        for enc in (f"cp{self.cp}", "utf-8", "cp1252"):
            try:
                return raw.decode(enc)
            except (LookupError, UnicodeDecodeError):
                continue
        return raw.decode("latin-1")

    def stored_enum(self, r):
        return r.u8()

    def flags(self, r, nbits, pad_bits=32):
        nbytes = (nbits + 7) // 8
        v = r.read(nbytes)
        if nbytes == 3 and pad_bits == 32:
            r.read(1)
        return v

    def flag_reader(self, r, present, pad_bits=32):
        pos = 0
        nbytes = 0
        for p in present:
            if not p:
                continue
            if pos == 0:
                nbytes += 1
                r.read(1)
            pos = (pos + 1) % 8
        if nbytes == 3 and pad_bits == 32:
            r.read(1)

    def read_flags(self, r, present):
        res = []
        pos = 0
        nbytes = 0
        cur = 0
        for p in present:
            if pos == 0:
                cur = r.u8()
                nbytes += 1
            res.append(bool(cur & (1 << pos)))
            pos = (pos + 1) % 8
        if nbytes == 3:
            r.read(1)
        return res

    def winver(self, r):
        # two TSetupVersionData records (MinVersion, OnlyBelowVersion), 10 bytes each
        for _ in range(2):
            r.read(4)  # win version: build u16, minor u8, major u8
            r.read(4)  # NT version
            r.read(2)  # NT service pack

    # ---------- setup header ----------
    def load_header(self, r):
        V = self.V
        self.string(r)  # app_name
        self.string(r)  # app_versioned_name
        self.string(r)  # app_id
        self.string(r)  # app_copyright
        self.string(r)  # app_publisher
        self.string(r)  # app_publisher_url
        if self.ge((5, 1, 13)):
            self.string(r)  # app_support_phone
        self.string(r)  # app_support_url
        self.string(r)  # app_updates_url
        self.string(r)  # app_version
        self.string(r)  # default_dir_name
        self.string(r)  # default_group_name
        self.string(r)  # base_filename
        if V < (5, 2, 5):
            self.string(r)
            self.string(r)
            self.string(r)
        self.string(r)  # uninstall_files_dir
        self.string(r)  # uninstall_display_name
        self.string(r)  # uninstall_display_icon
        self.string(r)  # app_mutex
        self.string(r)  # default_user_info_name
        self.string(r)  # default_user_info_org
        self.string(r)  # default_user_info_serial
        self.string(r)  # app_readme_file
        self.string(r)  # app_contact
        self.string(r)  # app_comments
        self.string(r)  # app_modify_path
        if self.ge((5, 3, 8)):
            self.string(r)  # create_uninstall_reg_key
        if self.ge((5, 3, 10)):
            self.string(r)  # uninstallable
        if self.ge((5, 5, 0)):
            self.string(r)  # close_applications_filter
        if self.ge((5, 5, 6)):
            self.string(r)  # setup_mutex
        if self.ge((5, 6, 1)):
            self.string(r)
            self.string(r)
        if self.ge((6, 3, 0)):
            self.string(r)
            self.string(r)
        if self.ge((5, 2, 5)):
            self.string(r)  # license_text
            self.string(r)  # info_before
            self.string(r)  # info_after
        if (5, 2, 1) <= V < (5, 3, 10):
            self.string(r)  # uninstaller signature
        if self.ge((5, 2, 5)):
            self.string(r)  # compiled_code
        if self.ge((2, 0, 6)) and not self.unicode:
            r.read(32)  # lead byte set
        self.language_count = r.u32() if self.ge((4, 0, 0)) else 1
        self.message_count = r.u32() if self.ge((4, 2, 1)) else 0
        self.permission_count = r.u32() if self.ge((4, 1, 0)) else 0
        self.type_count = r.u32()
        self.component_count = r.u32()
        self.task_count = r.u32()
        self.directory_count = r.u32()
        self.file_count = r.u32()
        self.data_entry_count = r.u32()
        self.icon_count = r.u32()
        self.ini_entry_count = r.u32()
        self.registry_entry_count = r.u32()
        self.delete_entry_count = r.u32()
        self.uninstall_delete_entry_count = r.u32()
        self.run_entry_count = r.u32()
        self.uninstall_run_entry_count = r.u32()
        self.winver(r)
        r.u32()  # back_color
        r.u32()  # back_color2
        if V < (5, 5, 7):
            r.u32()  # image_back_color
        if self.ge((6, 0, 0)):
            self.stored_enum(r)  # wizard_style
            r.u32()
            r.u32()
        if self.ge((5, 5, 7)):
            self.stored_enum(r)  # wizard image alpha format
        if self.ge((5, 3, 9)):
            r.read(20)  # password sha1
        else:
            r.read(16)  # md5
        r.read(8)  # password salt
        r.i64()  # extra disk space required
        r.u32()  # slices per disk
        self.stored_enum(r)  # uninstall log mode
        self.stored_enum(r)  # dir exists warning
        self.stored_enum(r)  # privileges required
        if self.ge((5, 7, 0)):
            self.flags(r, 2)
        self.stored_enum(r)  # show language dialog
        self.stored_enum(r)  # language detection method
        c = self.stored_enum(r)  # compression method
        self.compression_name = ["stored", "zlib", "bzip2", "lzma1", "lzma2"][c] if c < 5 else "unknown"
        if self.ge((5, 6, 0)):
            self.flags(r, 5)
            self.flags(r, 5)
        elif self.ge((5, 1, 0)):
            self.flags(r, 4)
            self.flags(r, 4)
        if (5, 2, 1) <= V < (5, 3, 10):
            r.u32()
            r.u32()
        if self.ge((5, 3, 3)):
            self.stored_enum(r)
            self.stored_enum(r)
        if self.ge((5, 5, 0)):
            r.u64()  # uninstall display size
        self.flag_reader(r, self.header_option_flags())

    def header_option_flags(self):
        # presence of each TSetupHeaderOption in order, for 5.x/6.0
        f = [True]  # disable startup prompt
        if self.V < (5, 3, 10):
            f.append(True)  # uninstallable
        f.append(True)  # create app dir
        if self.V < (5, 3, 3):
            f.append(True)  # disable dir page
        if self.V < (1, 3, 6):
            f.append(True)
        if self.V < (5, 3, 3):
            f.append(True)  # disable program group page
        f.append(True)  # allow no icons
        if self.V < (3, 0, 0) or self.V >= (3, 0, 3):
            f.append(True)  # always restart
        if self.V < (1, 3, 3):
            f.append(True)
        f.append(True)  # always use personal group
        if self.V < (6, 4, 0, 1):
            f += [True, True, True, True]
        f.append(True)  # enable dir doesn't exist warning
        if self.V < (4, 1, 2):
            f.append(True)
        f.append(True)  # password
        if self.V >= (1, 2, 6):
            f.append(True)
        if self.V >= (1, 2, 14):
            f.append(True)
        if self.V < (3, 0, 4):
            f.append(True)
        if self.V < (3, 0, 0):
            f.append(True)
        if self.V < (1, 3, 6):
            f.append(True)
        if self.V < (5, 6, 1):
            f.append(True)  # changes associations
        if (1, 3, 0) <= self.V < (5, 3, 8):
            f.append(True)
        if self.V >= (1, 3, 1):
            f.append(True)
        if (1, 3, 3) <= self.V < (6, 4, 0, 1):
            f.append(True)
        if self.V >= (1, 3, 10):
            f.append(True)
        if self.V >= (1, 3, 20):
            f.append(True)
        if self.V >= (2, 0, 0):
            f.append(True)  # use previous setup type
        if self.V >= (2, 0, 0):
            f += [True] * 6
        if self.V >= (2, 0, 7):
            f += [True, True]
        if (2, 0, 17) <= self.V < (4, 1, 5):
            f.append(True)
        if self.V >= (2, 0, 18):
            f.append(True)
        if self.V >= (3, 0, 0):
            f += [True, True]
        if self.V >= (3, 0, 1):
            f.append(True)
        if self.V >= (3, 0, 3):
            f.append(True)
        if self.V >= (4, 0, 0):
            f.append(True)
        if (4, 0, 0) <= self.V < (4, 0, 10):
            f.append(True)
        if (4, 0, 1) <= self.V < (4, 0, 10):
            f.append(True)
        if self.V >= (4, 0, 9):
            f.append(True)
        if self.V >= (4, 1, 3):
            f.append(True)
        if self.V >= (4, 1, 8):
            f += [True, True]
        if self.V >= (4, 2, 2):
            f.append(True)
        if (5, 0, 4) <= self.V < (5, 6, 1):
            f.append(True)
        if (5, 1, 7) <= self.V and not self.unicode:
            f.append(True)
        if self.V >= (5, 1, 13):
            f.append(True)
        if self.V >= (5, 2, 1):
            f.append(True)
        if self.V >= (5, 3, 8):
            f.append(True)
        if self.V >= (5, 3, 9):
            f.append(True)
        if self.V >= (5, 5, 0):
            f += [True, True, True]
        if self.V >= (5, 5, 7):
            f.append(True)
        if self.V >= (6, 0, 0):
            f += [True, True, True]
        if self.V >= (6, 3, 0):
            f.append(True)
        return f

    # ---------- table entries ----------
    def condition_data(self, r):
        self.string(r)  # components
        self.string(r)  # tasks
        if self.ge((4, 0, 1)):
            self.string(r)  # languages
        if self.ge((4, 0, 0)):
            self.string(r)  # check
        if self.ge((4, 1, 0)):
            self.string(r)  # after install
            self.string(r)  # before install

    def language_entry(self, r):
        if self.ge((4, 0, 0)):
            self.string(r)  # name
        self.string(r)  # language name
        for _ in range(4):
            self.string(r)  # fonts
        if self.ge((4, 0, 0)):
            self.string(r)  # data
        if self.ge((4, 0, 1)):
            for _ in range(3):
                self.string(r)  # license/info
        r.u32()  # language id
        if self.ge((4, 2, 2)) and not self.unicode:
            r.u32()  # codepage
        for _ in range(4):
            r.u32()  # font sizes
        if self.ge((5, 2, 3)):
            r.u8()  # right to left

    def message_entry(self, r):
        self.string(r)  # name
        self.string(r)  # value
        r.i32()  # language index

    def file_entry(self, r):
        self.string(r)  # source
        self._cur_dest = self.string(r)  # destination
        self.string(r)  # font name
        if self.ge((5, 2, 5)):
            self.string(r)  # strong assembly name
        self.condition_data(r)
        self.winver(r)
        self.location = r.u32()
        r.u32()  # attributes
        r.u64()  # external size
        r.read(2)  # permissions entry
        self.flag_reader(r, self.file_option_flags())
        self.stored_enum(r)  # file type

    def file_option_flags(self):
        f = [True] * 7  # confirm overwrite, never uninstall, restart, delete after, register server, type lib, shared
        if self.V < (2, 0, 0):
            f.append(True)
        f += [True, True]  # compare timestamp, font isn't truetype
        if self.V >= (1, 2, 5):
            f.append(True)
        if self.V >= (1, 2, 6):
            f.append(True)
        if self.V >= (1, 3, 21):
            f += [True, True]
        if self.V >= (1, 3, 25):
            f.append(True)
        if self.V >= (2, 0, 5):
            f.append(True)
        if self.V >= (3, 0, 1):
            f.append(True)
        if self.V >= (3, 0, 5):
            f += [True, True, True]
        if self.V >= (4, 0, 0):
            f.append(True)
        if self.V >= (4, 0, 5):
            f.append(True)
        if self.V >= (4, 1, 8):
            f.append(True)
        if self.V >= (4, 2, 1):
            f.append(True)
        if self.V >= (4, 2, 5):
            f.append(True)
        if self.V >= (5, 0, 3):
            f.append(True)
        if self.V >= (5, 1, 0):
            f.append(True)
        if self.V >= (5, 1, 2):
            f += [True, True]
        if self.V >= (5, 2, 0):
            f += [True, True, True]
        if self.V >= (5, 2, 5):
            f.append(True)
        return f

    def data_entry(self, r):
        e = {}
        e["first_slice"] = r.u32()
        e["last_slice"] = r.u32()
        e["offset"] = r.u32()
        e["file_offset"] = r.u64()
        e["file_size"] = r.u64()
        e["chunk_size"] = r.u64()
        if self.ge((5, 3, 9)):
            e["checksum"] = ("sha1", r.read(20))
        elif self.ge((4, 2, 0)):
            e["checksum"] = ("md5", r.read(16))
        elif self.ge((4, 0, 1)):
            e["checksum"] = ("crc32", r.u32())
        else:
            e["checksum"] = ("adler32", r.u32())
        r.i64()  # timestamp
        r.u32()  # file version ms
        r.u32()  # file version ls
        names = ["version_info_valid", "version_info_not_valid"]
        if (2, 0, 17) <= self.V < (4, 0, 1):
            names.append("bzipped")
        if self.ge((4, 0, 10)):
            names.append("timestamp_in_utc")
        if self.ge((4, 1, 0)):
            names.append("is_uninstaller_exe")
        if self.ge((4, 1, 8)):
            names.append("call_instruction_optimized")
        if self.ge((4, 2, 0)):
            names.append("touch")
        if self.ge((4, 2, 2)):
            names.append("chunk_encrypted")
        if self.ge((4, 2, 5)):
            names.append("chunk_compressed")
        if self.ge((5, 1, 13)):
            names.append("solid_break")
        if (5, 5, 7) <= self.V < (6, 3, 0):
            names += ["sign", "sign_once"]
        flags = dict(zip(names, self.read_flags(r, names)))
        # Before 4.2.5 every chunk was compressed and none were encrypted.
        e["chunk_compressed"] = flags.get("chunk_compressed", True)
        e["encrypted"] = flags.get("chunk_encrypted", False)
        e["call_instruction_optimized"] = flags.get("call_instruction_optimized", False)
        if e["chunk_compressed"] and self.compression_name not in ("zlib", "bzip2", "lzma1", "lzma2"):
            raise InnoError(f"unsupported file compression {self.compression_name!r}")
        e["compression"] = self.compression_name if e["chunk_compressed"] else "stored"
        if self.ge((6, 3, 0)):
            self.stored_enum(r)
        return e

    # ---------- main ----------
    def parse(self):
        self.find_offsets()
        vs = self.data[self.header_offset:self.header_offset + 64]
        txt = vs.split(b"\x00")[0].decode("latin-1")
        print("setup data version string:", ascii(txt))
        m = re.search(r"\((\d+)\.(\d+)\.(\d+)(?:\.(\d+))?\)", txt)
        if m is None:
            raise InnoError(f"unrecognised setup data version string {txt!r}")
        self.V = tuple(int(x or 0) for x in m.groups())
        self.setup_version = self.V[:3]
        if self.setup_version not in SUPPORTED_VERSIONS:
            supported = ", ".join(".".join(map(str, v)) for v in sorted(SUPPORTED_VERSIONS))
            msg = f"setup data version {'.'.join(map(str, self.V))} is not one of {supported}"
            if not self.force:
                raise InnoError(msg + " (use --force to try anyway)")
            warn(msg + "; continuing because of --force, output may be garbage")
        self.unicode = "(u)" in txt.lower() or self.V >= (6, 3, 0)
        self.compression_name = "unknown"
        head, next_pos = self.read_block_stream(self.header_offset + 64)
        print("header stream:", len(head), "bytes")
        hr = Reader(head)
        self.load_header(hr)
        self._check_counts(hr)
        for _ in range(self.language_count):
            self.language_entry(hr)
        for _ in range(self.message_count):
            self.message_entry(hr)
        for _ in range(self.permission_count):
            self.string(hr)
        for _ in range(self.type_count):
            self.string(hr)
            self.string(hr)
            if self.ge((4, 0, 1)):
                self.string(hr)
            self.string(hr)
            self.winver(hr)
            self.flags(hr, 1)
            if self.ge((4, 0, 3)):
                self.stored_enum(hr)
            hr.u64()
        for _ in range(self.component_count):
            self.string(hr)
            self.string(hr)
            self.string(hr)
            if self.ge((4, 0, 1)):
                self.string(hr)
            self.string(hr)
            hr.u64()  # extra disk space
            hr.i32()  # level
            hr.u8()  # used
            self.winver(hr)
            self.flags(hr, 5 if self.ge((4, 2, 3)) else (4 if self.ge((3, 0, 8)) else 3))
            hr.u64()  # size
        for _ in range(self.task_count):
            self.string(hr)
            self.string(hr)
            self.string(hr)
            self.string(hr)
            if self.ge((4, 0, 1)):
                self.string(hr)
            self.string(hr)
            hr.i32()  # level
            hr.u8()  # used
            self.winver(hr)
            self.flag_reader(hr, [True, True, True, True, True])
        self.directories = []
        for _ in range(self.directory_count):
            self.directories.append(self.string(hr))
            self.condition_data(hr)
            if (4, 0, 11) <= self.V < (4, 1, 0):
                self.string(hr)
            if self.ge((2, 0, 11)):
                hr.u32()  # attributes
            self.winver(hr)
            if self.ge((4, 1, 0)):
                hr.read(2)  # permissions entry
            self.flags(hr, 5 if self.ge((5, 2, 0)) else 3)
        self._file_dests = []
        self._file_locations = []
        for _ in range(self.file_count):
            self.file_entry(hr)
            self._file_dests.append(self._cur_dest)
            self._file_locations.append(self.location)
        for _ in range(self.icon_count):
            for _ in range(6):
                self.string(hr)
            self.condition_data(hr)
            if self.ge((5, 3, 5)):
                self.string(hr)
            if self.ge((6, 1, 0)):
                hr.read(16)
            self.winver(hr)
            hr.i32()  # icon index
            if self.ge((1, 3, 24)):
                hr.i32()  # show command
            if self.ge((1, 3, 15)):
                self.stored_enum(hr)
            if self.ge((2, 0, 7)):
                hr.u16()  # hotkey
            f = [True]
            if self.V < (1, 3, 26):
                f.append(True)
            f.append(True)
            f.append(True)
            if (5, 0, 3) <= self.V < (6, 3, 0):
                f.append(True)
            if self.ge((5, 4, 2)):
                f.append(True)
            if self.ge((5, 5, 0)):
                f.append(True)
            if self.ge((6, 1, 0)):
                f.append(True)
            self.flag_reader(hr, f)
        for _ in range(self.ini_entry_count):
            for _ in range(4):
                self.string(hr)
            self.condition_data(hr)
            self.winver(hr)
            self.flags(hr, 5)
        for _ in range(self.registry_entry_count):
            for _ in range(3):
                self.string(hr)
            self.condition_data(hr)
            if (4, 0, 11) <= self.V < (4, 1, 0):
                self.string(hr)
            self.winver(hr)
            hr.u32()  # root key
            if self.ge((4, 1, 0)):
                hr.read(2)  # permissions entry
            self.stored_enum(hr)  # value type
            f = [True, True, True, True, True]
            if self.ge((1, 2, 6)):
                f.append(True)
            if self.ge((1, 3, 9)):
                f += [True, True]
            if self.ge((1, 3, 12)):
                f.append(True)
            if self.ge((1, 3, 16)):
                f.append(True)
            if self.ge((5, 1, 0)):
                f += [True, True]
            self.flag_reader(hr, f)
        for _ in range(self.delete_entry_count + self.uninstall_delete_entry_count):
            self.string(hr)
            self.condition_data(hr)
            self.winver(hr)
            self.stored_enum(hr)
        for _ in range(self.run_entry_count + self.uninstall_run_entry_count):
            for _ in range(4):
                self.string(hr)
            if self.ge((2, 0, 2)):
                self.string(hr)
            if self.ge((5, 1, 13)):
                self.string(hr)
            self.string(hr)
            self.condition_data(hr)
            self.winver(hr)
            if self.ge((1, 3, 24)):
                hr.i32()  # show command
            self.stored_enum(hr)  # wait
            f = [True, True, True, True, True, True]
            if self.ge((2, 0, 8)):
                f.append(True)
            if self.ge((5, 1, 10)):
                f += [True, True]
            if self.ge((5, 2, 0)):
                f.append(True)
            if self.ge((6, 1, 0)):
                f.append(True)
            if self.ge((6, 3, 0)):
                f.append(True)
            self.flag_reader(hr, f)
        if self.ge((5, 6, 0)):
            n = hr.u32()
            for _ in range(n):
                self.string(hr)
            n = hr.u32()
            for _ in range(n):
                self.string(hr)
        else:
            self.string(hr)
            self.string(hr)
        if self.compression_name == "bzip2" or \
           (self.compression_name == "lzma1" and self.V == (4, 1, 5, 0)) or \
           (self.compression_name == "zlib" and self.ge((4, 2, 6))):
            self.string(hr)  # decompressor dll
        if hr.p != len(head):
            raise InnoError(f"header stream parse ended at {hr.p}, expected {len(head)}")
        dr_data, _ = self.read_block_stream(next_pos)
        print("data entry stream:", len(dr_data), "bytes")
        dr = Reader(dr_data)
        if self.data_entry_count > len(dr_data):
            raise InnoError(f"data entry count {self.data_entry_count} exceeds the stream size")
        self.data_entries = [self.data_entry(dr) for _ in range(self.data_entry_count)]
        if dr.p != len(dr_data):
            raise InnoError(f"data entry stream parse ended at {dr.p}, expected {len(dr_data)}")

    def _check_counts(self, hr):
        # Every table entry occupies at least one byte, so a count larger than
        # the rest of the header stream is corrupt; fail before looping on it.
        left = hr.remaining()
        for name in ("language_count", "message_count", "permission_count", "type_count",
                     "component_count", "task_count", "directory_count", "file_count",
                     "icon_count", "ini_entry_count", "registry_entry_count",
                     "delete_entry_count", "uninstall_delete_entry_count", "run_entry_count",
                     "uninstall_run_entry_count"):
            if getattr(self, name) > left:
                raise InnoError(f"{name} {getattr(self, name)} exceeds the header stream size")

    def chunk_reader(self, chunk, need):
        """Return the first `need` decompressed bytes of a chunk.

        `need` is the end of the furthest file stored in the chunk; a chunk
        that decompresses to fewer bytes is truncated or corrupt.
        """
        pos = self.data_offset + chunk["offset"]
        d = self.data
        if d[pos:pos + 4] != b"zlb\x1a":
            raise InnoError(f"bad chunk magic at {pos:#x}: {d[pos:pos + 4]!r}")
        p = pos + 4
        size = chunk["chunk_size"]
        if p + size > len(d):
            raise InnoError(f"chunk at {pos:#x} is truncated: needs {size} bytes, "
                            f"file has {max(0, len(d) - p)}")
        out = bounded_decompress(chunk["compression"], d[p:p + size], need, strict=False)
        if len(out) < need:
            raise InnoError(f"chunk at {pos:#x} decompressed to {len(out)} bytes, "
                            f"its files need {need}")
        return out

    def _verify(self, e, content):
        kind, want = e["checksum"]
        if kind == "sha1":
            got = hashlib.sha1(content).digest()
        elif kind == "md5":
            got = hashlib.md5(content).digest()
        elif kind == "crc32":
            got = zlib.crc32(content) & 0xFFFFFFFF
        else:
            got = zlib.adler32(content) & 0xFFFFFFFF
        return got == want, kind

    def _plan(self, max_chunk, max_total):
        """Decide what to extract, before anything is written.

        Returns the names of each data entry, the chunks as (first entry,
        bytes needed, indexes of its data entries) in the order of the file,
        and the number of files that cannot be extracted. Raises InnoError if
        a limit would be exceeded. One chunk can hold many files and one file
        can have many names, so the size of the output is counted separately
        from the size of the chunks.
        """
        failed = 0
        dests = {}
        for dest, loc in zip(self._file_dests, self._file_locations):
            if loc < len(self.data_entries):
                dests.setdefault(loc, []).append(dest)
            elif loc != 0xFFFFFFFF:  # that value marks a file outside the installer
                _error(dest, f"location {loc} is outside the data table")
                failed += 1
        grouped = {}
        for i, e in enumerate(self.data_entries):
            if e["first_slice"] != 0 or e["last_slice"] != 0:
                raise InnoError("multi-slice (disk-spanning) installers are not supported")
            key = (e["first_slice"], e["offset"], e["chunk_size"], e["compression"], e["encrypted"])
            grouped.setdefault(key, []).append(i)
        chunks = []
        unpacked = output = 0
        for key, idxs in sorted(grouped.items()):
            first = self.data_entries[idxs[0]]
            if first["encrypted"]:
                warn(f"skipping encrypted chunk {key}")
                failed += sum(len(dests.get(i, [])) for i in idxs)
                continue
            entries = [self.data_entries[i] for i in idxs]
            need = max(e["file_offset"] + e["file_size"] for e in entries)
            if need > max_chunk:
                raise InnoError(f"chunk at {first['offset']:#x} needs {need} bytes, over the "
                                f"{max_chunk}-byte limit (raise --max-chunk-mib)")
            unpacked += need
            output += sum(self.data_entries[i]["file_size"] * len(dests.get(i, [])) for i in idxs)
            chunks.append((first, need, sorted(idxs, key=lambda i: self.data_entries[i]["file_offset"])))
        for what, size in (("decompressed", unpacked), ("extracted", output)):
            if size > max_total:
                raise InnoError(f"total {what} size {size} would exceed {max_total} bytes "
                                "(raise --max-total-mib)")
        return dests, chunks, failed

    def _file_content(self, e, data):
        """Cut one file out of its chunk, undo the transform and verify it."""
        content = data[e["file_offset"]:e["file_offset"] + e["file_size"]]
        if e["call_instruction_optimized"]:
            if self.setup_version < (5, 2, 0):
                raise InnoError("pre-5.2.0 CALL transform not supported")
            content = undo_call_filter(content)
        ok, kind = self._verify(e, content)
        if not ok:
            raise InnoError(f"{kind} mismatch, file not written")
        return content

    def extract(self, outdir, max_chunk=DEFAULT_MAX_CHUNK, max_total=DEFAULT_MAX_TOTAL):
        """Extract every file; returns the number of files that failed.

        A chunk or file that is damaged is reported and the others are still
        extracted. An exceeded limit raises InnoError before anything is
        written.
        """
        dests, chunks, failed = self._plan(max_chunk, max_total)
        written = 0
        writer = SafeWriter(outdir)
        try:
            for first, need, idxs in chunks:
                try:
                    data = self.chunk_reader(first, need)
                except InnoError as ex:
                    names = [dest for i in idxs for dest in dests.get(i, [])]
                    if not names:
                        warn(f"{ex} (no file uses this chunk)")
                    for dest in names:
                        _error(dest, ex)
                    failed += len(names)
                    continue
                for i in idxs:
                    names = dests.get(i, [])
                    if not names:
                        continue
                    try:
                        content = self._file_content(self.data_entries[i], data)
                    except InnoError as ex:
                        for dest in names:
                            _error(dest, ex)
                        failed += len(names)
                        continue
                    for dest in names:
                        try:
                            if writer.write(dest, content):
                                written += 1
                        except (InnoError, OSError) as ex:
                            _error(dest, ex)
                            failed += 1
        finally:
            writer.close()
        print("wrote", written, "files to", outdir)
        if failed:
            print(failed, "file(s) failed", file=sys.stderr)
        return failed


# ---------- destination paths ----------

_RESERVED_NAMES = frozenset(
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"]
    + [f"{dev}{n}" for dev in ("COM", "LPT") for n in "0123456789\u00b9\u00b2\u00b3"]
)
_WINDOWS_INVALID = re.compile(r'[<>:"|?*]')
_MAX_COMPONENT_BYTES = 255
# Far above what an installer needs; deeper trees cannot be opened or deleted
# by many programs.
_MAX_COMPONENTS = 64
_MAX_PATH_CHARS = 1024


def sanitize_components(dest):
    """Map an Inno destination ("{app}\\sub\\file.dll") to safe path parts.

    Braces are stripped *before* validation, so "{..}" is rejected like "..".
    Raises UnsafePath for anything that could escape the output directory or
    that a Windows file system cannot represent faithfully.
    """
    for ch in dest:
        if ord(ch) < 0x20 or 0x7F <= ord(ch) <= 0x9F:
            raise UnsafePath(f"control character {ch!r} in destination")
    d = dest.replace("\\", "/")
    if len(d) >= 2 and d[1] == ":" and d[0].isascii() and d[0].isalpha():
        d = d[2:]
    parts = []
    for raw in d.split("/"):
        if raw == "":
            continue  # leading, trailing or doubled separator
        part = raw
        if len(part) >= 2 and part.startswith("{") and part.endswith("}"):
            part = part[1:-1]
        part = _WINDOWS_INVALID.sub("_", part)
        if part.strip(". ") == "":
            raise UnsafePath(f"path component {raw!r} is empty or dot-only")
        if part[-1] in ". ":
            raise UnsafePath(f"path component {raw!r} ends with a dot or space")
        if part.split(".", 1)[0].rstrip(" ").upper() in _RESERVED_NAMES:
            part = "_" + part
        if len(part.encode("utf-8", "surrogatepass")) > _MAX_COMPONENT_BYTES:
            raise UnsafePath(f"path component {raw[:40]!r}... is too long")
        parts.append(part)
    if not parts:
        raise UnsafePath(f"destination {dest!r} has no file name")
    if len(parts) > _MAX_COMPONENTS or sum(map(len, parts)) + len(parts) - 1 > _MAX_PATH_CHARS:
        raise UnsafePath("the path is too long or too deep")
    return parts


def sanitize_path(dest):
    return "/".join(sanitize_components(dest))


def _is_link_or_reparse(st):
    return stat.S_ISLNK(st.st_mode) or bool(
        getattr(st, "st_file_attributes", 0) & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0))


class SafeWriter:
    """Writes files under one output directory without ever leaving it.

    The directory must be new or empty. On POSIX every component is opened
    relative to its parent with O_NOFOLLOW, so a symlink planted anywhere in
    the tree (even concurrently) is refused. Elsewhere each component is
    lstat-checked for links/reparse points and the final path must resolve
    inside the root. Files are created with O_EXCL and never overwritten;
    names that collide case-insensitively get a "~N" suffix.
    """

    _DIR_FD = (os.open in os.supports_dir_fd and os.mkdir in os.supports_dir_fd
               and hasattr(os, "O_NOFOLLOW") and hasattr(os, "O_DIRECTORY"))

    def __init__(self, outdir):
        self.root = Path(outdir)
        try:
            st = os.lstat(self.root)
        except FileNotFoundError:
            self.root.parent.mkdir(parents=True, exist_ok=True)
            os.mkdir(self.root, 0o700)
        else:
            if not stat.S_ISDIR(st.st_mode) or _is_link_or_reparse(st):
                raise InnoError(f"output path {self.root} exists and is not a plain directory")
            if any(os.scandir(self.root)):
                raise InnoError(f"output directory {self.root} is not empty")
        self.root_real = self.root.resolve()
        self.root_fd = None
        if self._DIR_FD:
            self.root_fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
                                   | getattr(os, "O_CLOEXEC", 0))
        self.files = {}  # case-folded relative path -> sha256 of content
        self.dirs = set()
        # Key of a wanted name -> (number of the next "~N" to try, digests of
        # the files that have the earlier ones). Without it, many files with
        # one name would take quadratic time.
        self.taken = {}

    def close(self):
        if self.root_fd is not None:
            os.close(self.root_fd)
            self.root_fd = None

    @staticmethod
    def _key(parts):
        return unicodedata.normalize("NFC", "/".join(parts)).casefold()

    def _unique(self, parts, digest):
        """Return the parts to write, or None if this exact file exists."""
        stem, dot, ext = parts[-1].rpartition(".")
        if not dot or not stem:
            stem, ext = parts[-1], ""
        else:
            ext = "." + ext
        wanted = self._key(parts)
        n, digests = self.taken.get(wanted, (1, set()))
        if digest in digests:
            return None
        while True:
            candidate = parts if n == 1 else parts[:-1] + [f"{stem}~{n}{ext}"]
            key = self._key(candidate)
            prev = self.files.get(key)
            if prev is None and key not in self.dirs:
                return candidate
            if prev is not None:
                digests.add(prev)
            n += 1
            self.taken[wanted] = (n, digests)
            if prev == digest:
                return None

    def write(self, dest, content):
        """Write one file; returns False if an identical copy was already written."""
        parts = sanitize_components(dest)
        digest = hashlib.sha256(content).digest()
        target = self._unique(parts, digest)
        if target is None:
            return False
        if target is not parts:
            warn(f"{dest!r} collides with an earlier file, written as {'/'.join(target)!r}")
        for i in range(1, len(target)):
            if self._key(target[:i]) in self.files:
                raise UnsafePath(f"{'/'.join(target[:i])!r} is already a file")
        if self.root_fd is not None:
            self._write_dirfd(target, content)
        else:
            self._write_portable(target, content)
        self.files[self._key(target)] = digest
        for i in range(1, len(target)):
            self.dirs.add(self._key(target[:i]))
        return True

    def _write_dirfd(self, parts, content):
        flags_dir = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
        fd = os.dup(self.root_fd)
        try:
            for comp in parts[:-1]:
                try:
                    os.mkdir(comp, 0o755, dir_fd=fd)
                except FileExistsError:
                    pass
                nfd = os.open(comp, flags_dir, dir_fd=fd)  # ELOOP/ENOTDIR on a link or file
                os.close(fd)
                fd = nfd
            out = os.open(parts[-1], os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                          | getattr(os, "O_CLOEXEC", 0), 0o644, dir_fd=fd)
        finally:
            os.close(fd)
        with os.fdopen(out, "wb") as f:
            f.write(content)

    def _write_portable(self, parts, content):
        cur = self.root
        for comp in parts[:-1]:
            cur = cur / comp
            try:
                st = os.lstat(cur)
            except FileNotFoundError:
                os.mkdir(cur)
                st = os.lstat(cur)
            if _is_link_or_reparse(st) or not stat.S_ISDIR(st.st_mode):
                raise UnsafePath(f"{str(cur)!r} is a link, reparse point or file")
        out = cur / parts[-1]
        if not out.parent.resolve().is_relative_to(self.root_real):
            raise UnsafePath(f"{str(out)!r} resolves outside {self.root_real}")
        fd = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
                     | getattr(os, "O_NOINHERIT", 0) | getattr(os, "O_NOFOLLOW", 0), 0o644)
        with os.fdopen(fd, "wb") as f:
            f.write(content)


def main(argv=None):
    ap = argparse.ArgumentParser(description="Extract files from an Inno Setup 5.5.7/6.0.0 installer.")
    ap.add_argument("installer")
    ap.add_argument("outdir", nargs="?", help="new or empty directory to extract into "
                    "(omit to only parse and list the setup streams)")
    ap.add_argument("--force", action="store_true",
                    help="try setup-data versions other than 5.5.7 and 6.0.0")
    ap.add_argument("--max-chunk-mib", type=int, default=DEFAULT_MAX_CHUNK // MIB,
                    help="largest decompressed chunk accepted (default %(default)s)")
    ap.add_argument("--max-total-mib", type=int, default=DEFAULT_MAX_TOTAL // MIB,
                    help="largest total size accepted, both of the decompressed data and of the "
                    "files to write (default %(default)s)")
    args = ap.parse_args(argv)
    for stream in (sys.stdout, sys.stderr):
        # A name the terminal's encoding lacks must not stop the extraction.
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="backslashreplace")
    try:
        s = Setup(args.installer, force=args.force)
        s.parse()
        if args.outdir is None:
            return 0
        failed = s.extract(args.outdir, max_chunk=args.max_chunk_mib * MIB,
                           max_total=args.max_total_mib * MIB)
    except (InnoError, OSError) as ex:
        print(f"error: {ex}", file=sys.stderr)
        return 2
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
