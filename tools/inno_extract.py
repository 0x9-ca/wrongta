#!/usr/bin/env python3
"""
Minimal Inno Setup extractor written from the documented Inno Setup data
format (cross-checked against innoextract's public structure notes and the
Inno Setup 5.5.7 source records in Struct.pas).

Supported: Inno Setup 5.5.7 (ANSI) and 6.0.0 (Unicode) installers, which is
what the Rongta driver packages use. It parses the setup header, file and
directory tables and the compressed file-location table, then decompresses
and writes the embedded files.

Usage: inno_extract.py <installer.exe> <output-dir>
"""
import bz2
import lzma
import re
import struct
import sys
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


class Reader:
    def __init__(self, data):
        self.b = data
        self.p = 0

    def read(self, n):
        if self.p + n > len(self.b):
            raise EOFError(f"want {n} at {self.p}, have {len(self.b) - self.p}")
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


class Setup:
    def __init__(self, path):
        self.path = Path(path)
        self.data = self.path.read_bytes()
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
            raise RuntimeError("no Inno Setup loader magic found")
        r = Reader(self.data)
        r.p = pos + 12
        r.u32()  # revision
        r.u32()  # checksum placeholder
        self.exe_offset = r.u32()
        self.exe_uncompressed_size = r.u32()
        self.exe_checksum = r.u32()
        self.header_offset = r.u32()
        self.data_offset = r.u32()

    # ---------- block stream ----------
    def read_block_stream(self, pos):
        r = Reader(self.data)
        r.p = pos
        expect_crc = r.u32()
        stored_size = r.u32()
        compressed = r.u8()
        raw = r.read(stored_size)
        if zlib.crc32(struct.pack("<IB", stored_size, compressed)) & 0xFFFFFFFF != expect_crc:
            raise RuntimeError("block header crc mismatch")
        payload = bytearray()
        q = 0
        while q < len(raw):
            crc = struct.unpack_from("<I", raw, q)[0]
            q += 4
            chunk = raw[q:q + 4096]
            q += len(chunk)
            if zlib.crc32(chunk) & 0xFFFFFFFF != crc:
                raise RuntimeError("block chunk crc mismatch")
            payload += chunk
        if not compressed:
            out = bytes(payload)
        elif self.setup_version < (4, 1, 6):
            out = zlib.decompress(bytes(payload))
        else:
            known = self.compression_name
            candidates = [known] if known in ("zlib", "bzip2", "lzma1", "lzma2") else []
            for c in ("lzma1", "lzma2", "zlib", "bzip2"):
                if c not in candidates:
                    candidates.append(c)
            out, last = None, None
            for c in candidates:
                try:
                    out = self._decompress(c, payload)
                    break
                except Exception as ex:  # noqa: BLE001
                    last = ex
            if out is None:
                raise RuntimeError(f"could not decompress block stream: {last}")
        return out, pos + 9 + stored_size

    @staticmethod
    def _decompress(name, payload):
        if name == "zlib":
            return zlib.decompress(bytes(payload))
        if name == "bzip2":
            return bz2.decompress(bytes(payload))
        if name == "lzma1":
            props = payload[0]
            dict_size = struct.unpack("<I", payload[1:5])[0]
            filt = [{"id": lzma.FILTER_LZMA1, "dict_size": dict_size,
                     "lc": props % 9, "lp": (props // 9) % 5, "pb": props // 45}]
            return lzma.decompress(bytes(payload[5:]), format=lzma.FORMAT_RAW, filters=filt)
        if name == "lzma2":
            prop = payload[0]
            dict_size = 0xFFFFFFFF if prop == 40 else ((2 | (prop & 1)) << (prop // 2 + 11))
            filt = [{"id": lzma.FILTER_LZMA2, "dict_size": dict_size}]
            return lzma.decompress(bytes(payload[1:]), format=lzma.FORMAT_RAW, filters=filt)
        raise RuntimeError("unsupported compression " + name)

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
            r.read(20)  # sha1
        elif self.ge((4, 2, 0)):
            r.read(16)  # md5
        else:
            r.u32()
        r.i64()  # timestamp
        r.u32()  # file version ms
        r.u32()  # file version ls
        f = [True, True]  # version info valid / not valid
        if (2, 0, 17) <= self.V < (4, 0, 1):
            f.append(True)
        if self.ge((4, 0, 10)):
            f.append(True)
        if self.ge((4, 1, 0)):
            f.append(True)
        if self.ge((4, 1, 8)):
            f.append(True)
        if self.ge((4, 2, 0)):
            f.append(True)
        if self.ge((4, 2, 2)):
            f.append(True)
        if self.ge((4, 2, 5)):
            f.append(True)
        if self.ge((5, 1, 13)):
            f.append(True)
        if (5, 5, 7) <= self.V < (6, 3, 0):
            f += [True, True]
        flags = self.read_flags(r, f)
        e["chunk_compressed"] = flags[7] if len(flags) > 7 else True
        e["encrypted"] = flags[6] if len(flags) > 6 else False
        e["compression"] = self.compression_name if e["chunk_compressed"] else "stored"
        if self.ge((6, 3, 0)):
            self.stored_enum(r)
        return e

    # ---------- main ----------
    def parse(self):
        self.find_offsets()
        vs = self.data[self.header_offset:self.header_offset + 64]
        txt = vs.split(b"\x00")[0].decode("latin-1")
        print("setup data version string:", txt)
        m = re.search(r"\((\d+)\.(\d+)\.(\d+)(?:\.(\d+))?\)", txt)
        self.V = tuple(int(x or 0) for x in m.groups())
        self.setup_version = self.V[:3]
        self.unicode = "(u)" in txt.lower() or self.V >= (6, 3, 0)
        self.compression_name = "unknown"
        r = Reader(self.data)
        r.p = self.header_offset + 64
        head, next_pos = self.read_block_stream(r.p)
        print("header stream:", len(head), "bytes")
        hr = Reader(head)
        self.load_header(hr)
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
            raise RuntimeError(f"header stream parse ended at {hr.p}, expected {len(head)}")
        dr_data, _ = self.read_block_stream(next_pos)
        print("data entry stream:", len(dr_data), "bytes")
        dr = Reader(dr_data)
        self.data_entries = [self.data_entry(dr) for _ in range(self.data_entry_count)]

    def chunk_reader(self, chunk):
        pos = self.data_offset + chunk["offset"]
        d = self.data
        if d[pos:pos + 4] != b"zlb\x1a":
            raise RuntimeError(f"bad chunk magic at {pos:#x}: {d[pos:pos + 4]!r}")
        p = pos + 4
        size = chunk["chunk_size"]
        comp = chunk["compression"]
        if comp == "stored":
            return d[p:p + size]
        if comp == "zlib":
            return zlib.decompress(d[p:p + size])
        if comp == "bzip2":
            return bz2.decompress(d[p:p + size])
        if comp == "lzma1":
            props = d[p]
            dict_size = struct.unpack("<I", d[p + 1:p + 5])[0]
            filt = [{"id": lzma.FILTER_LZMA1, "dict_size": dict_size,
                     "lc": props % 9, "lp": (props // 9) % 5, "pb": props // 45}]
            return lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=filt).decompress(
                d[p + 5:p + size])
        if comp == "lzma2":
            prop = d[p]
            dict_size = 0xFFFFFFFF if prop == 40 else ((2 | (prop & 1)) << (prop // 2 + 11))
            filt = [{"id": lzma.FILTER_LZMA2, "dict_size": dict_size}]
            return lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=filt).decompress(
                d[p + 1:p + size])
        raise RuntimeError("unknown chunk compression " + comp)

    def extract(self, outdir):
        outdir = Path(outdir)
        locs = {}
        for dest, loc in zip(self._file_dests, self._file_locations):
            if loc < len(self.data_entries):
                locs.setdefault(loc, []).append(dest)
        chunks = {}
        for i, e in enumerate(self.data_entries):
            key = (e["first_slice"], e["offset"], e["chunk_size"], e["compression"], e["encrypted"])
            chunks.setdefault(key, []).append(i)
        written = 0
        for key, idxs in sorted(chunks.items()):
            first = self.data_entries[idxs[0]]
            if first["encrypted"]:
                print("skipping encrypted chunk", key)
                continue
            data = self.chunk_reader(first)
            for i in sorted(idxs, key=lambda x: self.data_entries[x]["file_offset"]):
                e = self.data_entries[i]
                content = data[e["file_offset"]:e["file_offset"] + e["file_size"]]
                for dest in locs.get(i, []):
                    rel = sanitize_path(dest)
                    if not rel:
                        continue
                    out = outdir / rel
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_bytes(content)
                    written += 1
        print("wrote", written, "files to", outdir)


def sanitize_path(dest):
    d = dest.replace("\\", "/")
    if len(d) >= 2 and d[1] == ":":
        d = d[2:]
    parts = []
    for part in d.split("/"):
        if not part or part == "." or part == "..":
            continue
        if part.startswith("{") and part.endswith("}"):
            part = part[1:-1]
        part = re.sub(r'[<>:"|?*]', "_", part)
        if part:
            parts.append(part)
    return "/".join(parts)


if __name__ == "__main__":
    s = Setup(sys.argv[1])
    s.parse()
    if len(sys.argv) > 2:
        s.extract(sys.argv[2])
