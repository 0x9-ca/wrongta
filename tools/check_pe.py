#!/usr/bin/env python3
"""
Checks the Windows binaries of a release before they are packaged.

Usage: check_pe.py --arch x86|x64|arm64 --version VERSION FILE...

Every binary must
  * be built for the processor of its package;
  * use address space randomisation, no-execute data and Control Flow Guard;
  * load its static imports from System32 only (DependentLoadFlags, set by
    /DEPENDENTLOADFLAG in .cargo/config.toml) and have no delayed imports,
    which that flag does not cover;
  * not need a run-time DLL that a clean Windows lacks (Visual C++
    redistributable, UCRT forwarders, mingw). Such a DLL is searched for on
    %PATH%, also inside spoolsv.exe.
Known file names must also have the right subsystem, wrongta_ui.dll exactly
the two exports that Windows looks up by name, and the programs a manifest
with asInvoker and the version of the release.

The binaries were built by the same job, so this finds mistakes in the build.
It is no protection against a hostile file.

Requires Python 3.9+. Exit status: 0 all checks passed, 1 a check failed.
"""
import argparse
import os
import re
import struct
import sys
import xml.etree.ElementTree as ElementTree

MACHINES = {"x86": 0x14C, "x64": 0x8664, "arm64": 0xAA64}
HIGH_ENTROPY_VA = 0x20
DYNAMIC_BASE = 0x40
NX_COMPAT = 0x100
GUARD_CF = 0x4000
LOAD_LIBRARY_SEARCH_SYSTEM32 = 0x800
# Indexes of the data directories.
EXPORTS, IMPORTS, RESOURCES, LOAD_CONFIG, DELAY_IMPORTS = 0, 1, 2, 10, 13
RT_VERSION, RT_MANIFEST = 16, 24

NON_OS_DLL = re.compile(
    r"(vcruntime\d+.*|msvcp\d+.*|api-ms-win-crt-.*|ucrtbase.*|libgcc_s.*|libstdc\+\+.*|"
    r"libwinpthread.*|concrt\d+.*)\.dll", re.I)
# wrongta-gui is a Windows GUI program (2: no console window), wrongta-tool a
# console program (3).
SUBSYSTEMS = {"wrongta-gui.exe": 2, "wrongta-tool.exe": 3}
# Undecorated also for x86, where the linker could make them _Name@12.
DLL_EXPORTS = {"wrongta_ui.dll": {"DllCanUnloadNow", "DllGetClassObject"}}


class Image:
    """The parts of a PE file that the checks need."""

    def __init__(self, data):
        self.data = data
        pe = self.number("<I", 0x3C)
        if data[pe:pe + 4] != b"PE\0\0":
            raise ValueError("not a PE file")
        self.machine = self.number("<H", pe + 4)
        section_count = self.number("<H", pe + 6)
        optional = pe + 24
        self.pe32_plus = self.number("<H", optional) == 0x20B
        self.subsystem = self.number("<H", optional + 68)
        self.characteristics = self.number("<H", optional + 70)
        self.directories = optional + (112 if self.pe32_plus else 96)
        sections = optional + self.number("<H", pe + 20)
        self.sections = [struct.unpack_from("<IIII", data, sections + 40 * i + 8)
                         for i in range(section_count)]

    def number(self, form, offset):
        return struct.unpack_from(form, self.data, offset)[0]

    def directory(self, index):
        """Address and size of a data directory."""
        return struct.unpack_from("<II", self.data, self.directories + 8 * index)

    def offset(self, rva):
        for virtual_size, address, raw_size, raw in self.sections:
            if address <= rva < address + max(virtual_size, raw_size):
                return rva - address + raw
        raise ValueError(f"address {rva:#x} is outside the sections")

    def text(self, rva):
        start = self.offset(rva)
        return self.data[start:self.data.index(b"\0", start)].decode("ascii", "replace")

    def imports(self):
        rva, _ = self.directory(IMPORTS)
        names = []
        while rva:
            name = self.number("<I", self.offset(rva) + 12)
            if not name:
                break
            names.append(self.text(name))
            rva += 20
        return names

    def exports(self):
        rva, _ = self.directory(EXPORTS)
        if not rva:
            return set()
        table = self.offset(rva)
        names = self.offset(self.number("<I", table + 32))
        return {self.text(self.number("<I", names + 4 * i))
                for i in range(self.number("<I", table + 24))}

    def dependent_load_flags(self):
        rva, _ = self.directory(LOAD_CONFIG)
        return self.number("<H", self.offset(rva) + (0x4E if self.pe32_plus else 0x36)) if rva else 0

    def resource(self, *path):
        """The data of resource (type, id) in its first language, or None."""
        rva, _ = self.directory(RESOURCES)
        if not rva:
            return None
        root = table = self.offset(rva)
        for wanted in (*path, None):
            named, numbered = struct.unpack_from("<HH", self.data, table + 12)
            entries = [struct.unpack_from("<II", self.data, table + 16 + 8 * i)
                       for i in range(named + numbered)]
            found = [target for key, target in entries if wanted is None or key == wanted]
            if not found:
                return None
            table = root + (found[0] & 0x7FFFFFFF)
        data_rva, size = struct.unpack_from("<II", self.data, table)
        start = self.offset(data_rva)
        return self.data[start:start + size]


def execution_level(manifest):
    """(level, uiAccess) of an application manifest, None without one."""
    level = ElementTree.fromstring(manifest).find(
        ".//{urn:schemas-microsoft-com:asm.v3}requestedExecutionLevel")
    return None if level is None else (level.get("level"), level.get("uiAccess"))


def version_strings(block):
    """The strings of a VS_VERSIONINFO structure."""

    def nodes(start, end):
        while start < end:
            length, value_length, is_text = struct.unpack_from("<HHH", block, start)
            if length < 6 or start + length > end:
                raise ValueError("the version information is damaged")
            key_end = start + 6
            while block[key_end:key_end + 2] != b"\0\0":
                key_end += 2
                if key_end >= start + length:
                    raise ValueError("the version information is damaged")
            key = block[start + 6:key_end].decode("utf-16-le")
            value = align(key_end + 2)
            yield key, value, value_length * (2 if is_text else 1), start + length
            start = align(start + length)

    def align(offset):
        return (offset + 3) & ~3

    strings = {}
    for _, value, size, end in nodes(0, len(block)):  # VS_VERSION_INFO
        for name, info, _, info_end in nodes(align(value + size), end):
            if name != "StringFileInfo":
                continue
            for _, table, _, table_end in nodes(info, info_end):
                for key, text, text_size, _ in nodes(table, table_end):
                    raw = block[text:text + text_size].decode("utf-16-le")
                    strings[key] = raw.rstrip("\0")
    return strings


def check(name, data, arch, version):
    """Check one binary. Returns a line that describes it and the problems."""
    try:
        image = Image(data)
        imports = image.imports()
        exports = image.exports()
        load_flags = image.dependent_load_flags()
        manifest = image.resource(RT_MANIFEST, 1)
        level = execution_level(manifest) if manifest else None
        block = image.resource(RT_VERSION, 1)
        strings = version_strings(block) if block else {}
    except (ValueError, struct.error, ElementTree.ParseError) as ex:
        return f"{name}: unreadable", [f"cannot be read: {ex}"]
    summary = (f"{name}: machine={image.machine:#x} subsystem={image.subsystem} "
               f"DllCharacteristics={image.characteristics:#06x} DependentLoadFlags={load_flags:#x} "
               f"manifest={level} version={strings.get('ProductVersion')} "
               f"exports={sorted(exports)} imports={imports}")
    problems = []
    if image.machine != MACHINES[arch]:
        problems.append(f"built for machine {image.machine:#x}, expected {MACHINES[arch]:#x} ({arch})")
    required = {DYNAMIC_BASE: "address space randomisation (DYNAMICBASE)",
                NX_COMPAT: "no-execute data (NXCOMPAT)",
                GUARD_CF: "Control Flow Guard"}
    if image.pe32_plus:
        required[HIGH_ENTROPY_VA] = "64-bit address space randomisation (HIGHENTROPYVA)"
    problems += [f"built without {what}" for bit, what in required.items()
                 if not image.characteristics & bit]
    if not load_flags & LOAD_LIBRARY_SEARCH_SYSTEM32:
        problems.append("DependentLoadFlags lacks LOAD_LIBRARY_SEARCH_SYSTEM32")
    problems += [f"imports the non-OS run-time DLL {dll}" for dll in imports
                 if NON_OS_DLL.fullmatch(dll)]
    if image.directory(DELAY_IMPORTS)[0]:
        problems.append("has delayed imports")
    if name in SUBSYSTEMS:
        if image.subsystem != SUBSYSTEMS[name]:
            problems.append(f"the subsystem is {image.subsystem}, expected {SUBSYSTEMS[name]}")
        if level != ("asInvoker", "false"):
            problems.append(f"the manifest asks for {level}, expected asInvoker without uiAccess")
        for key in ("FileVersion", "ProductVersion"):
            if strings.get(key) != version:
                problems.append(f"{key} is {strings.get(key)}, expected {version}")
    if name in DLL_EXPORTS and exports != DLL_EXPORTS[name]:
        problems.append(f"exports {sorted(exports)}, expected {sorted(DLL_EXPORTS[name])}")
    return summary, problems


def main(argv=None):
    ap = argparse.ArgumentParser(description="Check the Windows binaries of a release.")
    ap.add_argument("--arch", required=True, choices=MACHINES)
    ap.add_argument("--version", required=True, help="the version the programs must report")
    ap.add_argument("files", nargs="+", metavar="FILE")
    args = ap.parse_args(argv)
    failed = False
    for path in args.files:
        with open(path, "rb") as f:
            data = f.read()
        summary, problems = check(os.path.basename(path), data, args.arch, args.version)
        print(summary)
        for problem in problems:
            print(f"::error file={path}::{problem}")
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
