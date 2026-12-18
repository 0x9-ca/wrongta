//! Processor architectures, spooler environments and PE image checks.
//!
//! The installer must only install binaries that match the architecture of
//! the running Windows: the spooler (`spoolsv.exe`) is always native, so a
//! 32-bit `rongta_mon.dll` cannot be loaded by a 64-bit spooler, and a
//! 32-bit installer running under WOW64 would copy files into `SysWOW64`
//! (file-system redirection) and register drivers for the wrong
//! environment. This module is platform independent so the checks can be
//! tested on any host.

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

/// `IMAGE_FILE_MACHINE_I386`.
pub const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
/// `IMAGE_FILE_MACHINE_AMD64`.
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
/// `IMAGE_FILE_MACHINE_ARM64`.
pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

/// A Windows processor architecture this project ships binaries for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    X86,
    X64,
    Arm64,
}

impl Machine {
    /// The architecture these binaries were compiled for.
    pub const fn current_build() -> Machine {
        if cfg!(target_arch = "x86") {
            Machine::X86
        } else if cfg!(target_arch = "aarch64") {
            Machine::Arm64
        } else {
            Machine::X64
        }
    }

    /// Map an `IMAGE_FILE_MACHINE_*` value.
    pub fn from_image_file_machine(value: u16) -> Option<Machine> {
        match value {
            IMAGE_FILE_MACHINE_I386 => Some(Machine::X86),
            IMAGE_FILE_MACHINE_AMD64 => Some(Machine::X64),
            IMAGE_FILE_MACHINE_ARM64 => Some(Machine::Arm64),
            _ => None,
        }
    }

    /// The `IMAGE_FILE_MACHINE_*` value of this architecture.
    pub fn image_file_machine(self) -> u16 {
        match self {
            Machine::X86 => IMAGE_FILE_MACHINE_I386,
            Machine::X64 => IMAGE_FILE_MACHINE_AMD64,
            Machine::Arm64 => IMAGE_FILE_MACHINE_ARM64,
        }
    }

    /// Spooler environment name (`pEnvironment` of the printing APIs).
    pub fn environment(self) -> &'static str {
        match self {
            Machine::X86 => "Windows NT x86",
            Machine::X64 => "Windows x64",
            Machine::Arm64 => "Windows ARM64",
        }
    }

    /// Architecture tag used in driver-store folder names
    /// (`ntprint.inf_<tag>_<hash>`).
    pub fn driver_store_tag(self) -> &'static str {
        match self {
            Machine::X86 => "x86",
            Machine::X64 => "amd64",
            Machine::Arm64 => "arm64",
        }
    }

    /// Sub directory of an inbox print driver package that holds the
    /// binaries for this architecture.
    pub fn driver_store_subdir(self) -> &'static str {
        match self {
            Machine::X86 => "I386",
            Machine::X64 => "Amd64",
            Machine::Arm64 => "ARM64",
        }
    }

    /// Name of the release package to use on this architecture.
    pub fn package_name(self) -> &'static str {
        match self {
            Machine::X86 => "x86 (32-bit)",
            Machine::X64 => "x64 (64-bit)",
            Machine::Arm64 => "ARM64",
        }
    }
}

impl fmt::Display for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Machine::X86 => "x86",
            Machine::X64 => "x64",
            Machine::Arm64 => "ARM64",
        })
    }
}

/// Explain why an installer built for `build` must not install on a system
/// whose native architecture is `native`, or `None` when they match.
pub fn mismatch_message(build: Machine, native: Machine) -> Option<String> {
    (build != native).then(|| {
        format!(
            "this is the {build} build, but Windows is {native}: the print spooler cannot \
             load {build} drivers or port monitors. Use the {} package instead",
            native.package_name()
        )
    })
}

/// Largest `e_lfanew` accepted when reading a PE header. Real images use a
/// few hundred bytes; the limit stops a corrupt file from making us seek
/// far into it.
const MAX_PE_HEADER_OFFSET: u32 = 64 * 1024;

/// Read the `Machine` field of a PE image's COFF header.
pub fn pe_machine<R: Read + Seek>(reader: &mut R) -> io::Result<u16> {
    let bad = |msg: &str| io::Error::new(io::ErrorKind::InvalidData, msg.to_string());
    let mut dos = [0u8; 0x40];
    reader.seek(SeekFrom::Start(0))?;
    reader
        .read_exact(&mut dos)
        .map_err(|_| bad("file is too short to be a Windows executable"))?;
    if &dos[..2] != b"MZ" {
        return Err(bad("not a Windows executable (missing MZ header)"));
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]);
    if !(0x40..=MAX_PE_HEADER_OFFSET).contains(&e_lfanew) {
        return Err(bad("not a Windows executable (bad PE header offset)"));
    }
    reader.seek(SeekFrom::Start(u64::from(e_lfanew)))?;
    let mut pe = [0u8; 6];
    reader
        .read_exact(&mut pe)
        .map_err(|_| bad("not a Windows executable (truncated PE header)"))?;
    if &pe[..4] != b"PE\0\0" {
        return Err(bad("not a Windows executable (missing PE signature)"));
    }
    Ok(u16::from_le_bytes([pe[4], pe[5]]))
}

/// Check that the PE image read from `reader` is built for `expected`.
pub fn check_pe_machine<R: Read + Seek>(reader: &mut R, expected: Machine) -> Result<(), String> {
    let machine = pe_machine(reader).map_err(|e| e.to_string())?;
    match Machine::from_image_file_machine(machine) {
        Some(m) if m == expected => Ok(()),
        Some(m) => Err(format!("it is built for {m}, but Windows is {expected}")),
        None => Err(format!(
            "it is built for an unsupported architecture (machine 0x{machine:04X}), \
             but Windows is {expected}"
        )),
    }
}

/// True when `dir_name` is a driver-store folder of the inbox `ntprint.inf`
/// package for `machine` (`ntprint.inf_amd64_<hash>`).
pub fn is_ntprint_store_dir(dir_name: &str, machine: Machine) -> bool {
    let prefix = format!("ntprint.inf_{}_", machine.driver_store_tag());
    dir_name.len() > prefix.len()
        && dir_name.is_char_boundary(prefix.len())
        && dir_name[..prefix.len()].eq_ignore_ascii_case(&prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image(machine: u16, e_lfanew: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; e_lfanew as usize + 24];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        bytes[0x3C..0x40].copy_from_slice(&e_lfanew.to_le_bytes());
        let pe = e_lfanew as usize;
        bytes[pe..pe + 4].copy_from_slice(b"PE\0\0");
        bytes[pe + 4..pe + 6].copy_from_slice(&machine.to_le_bytes());
        bytes
    }

    #[test]
    fn reads_the_machine_of_pe_images() {
        for (machine, expected) in [
            (IMAGE_FILE_MACHINE_I386, Machine::X86),
            (IMAGE_FILE_MACHINE_AMD64, Machine::X64),
            (IMAGE_FILE_MACHINE_ARM64, Machine::Arm64),
        ] {
            let mut file = Cursor::new(image(machine, 0x80));
            assert_eq!(pe_machine(&mut file).unwrap(), machine);
            assert_eq!(Machine::from_image_file_machine(machine), Some(expected));
            assert!(check_pe_machine(&mut file, expected).is_ok());
            assert_eq!(expected.image_file_machine(), machine);
        }
    }

    #[test]
    fn rejects_mismatched_and_malformed_images() {
        let mut x86 = Cursor::new(image(IMAGE_FILE_MACHINE_I386, 0x80));
        let err = check_pe_machine(&mut x86, Machine::X64).unwrap_err();
        assert!(err.contains("x86"), "{err}");

        let mut arm32 = Cursor::new(image(0x01C4, 0x80));
        assert!(check_pe_machine(&mut arm32, Machine::Arm64).is_err());

        assert!(pe_machine(&mut Cursor::new(b"MZ".to_vec())).is_err());
        assert!(pe_machine(&mut Cursor::new(vec![0u8; 0x100])).is_err());
        let mut far = image(IMAGE_FILE_MACHINE_AMD64, 0x80);
        far[0x3C..0x40].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        assert!(pe_machine(&mut Cursor::new(far)).is_err());
        let mut truncated = image(IMAGE_FILE_MACHINE_AMD64, 0x80);
        truncated.truncate(0x82);
        assert!(pe_machine(&mut Cursor::new(truncated)).is_err());
        let mut no_sig = image(IMAGE_FILE_MACHINE_AMD64, 0x80);
        no_sig[0x80] = b'X';
        assert!(pe_machine(&mut Cursor::new(no_sig)).is_err());
    }

    #[test]
    fn environments_match_the_spooler_names() {
        assert_eq!(Machine::X86.environment(), "Windows NT x86");
        assert_eq!(Machine::X64.environment(), "Windows x64");
        assert_eq!(Machine::Arm64.environment(), "Windows ARM64");
    }

    #[test]
    fn mismatch_is_reported_only_for_different_architectures() {
        assert!(mismatch_message(Machine::X64, Machine::X64).is_none());
        let msg = mismatch_message(Machine::X86, Machine::X64).unwrap();
        assert!(msg.contains("x64 (64-bit) package"), "{msg}");
        assert!(mismatch_message(Machine::X64, Machine::Arm64).is_some());
    }

    #[test]
    fn recognizes_ntprint_driver_store_folders() {
        assert!(is_ntprint_store_dir(
            "ntprint.inf_amd64_4e8a3e2a9d1c4b1a",
            Machine::X64
        ));
        assert!(is_ntprint_store_dir("NTPRINT.INF_AMD64_x", Machine::X64));
        assert!(!is_ntprint_store_dir("ntprint.inf_amd64_", Machine::X64));
        assert!(!is_ntprint_store_dir("ntprint4.inf_amd64_x", Machine::X64));
        assert!(!is_ntprint_store_dir("ntprint.inf_x86_x", Machine::X64));
        assert!(is_ntprint_store_dir("ntprint.inf_arm64_x", Machine::Arm64));
        assert!(!is_ntprint_store_dir("é", Machine::X86));
    }
}
