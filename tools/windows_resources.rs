//! Gives a Windows program a manifest and version information.
//!
//! The build scripts of rongta-tool and rongta-gui include this file with
//! `#[path]`. It writes the two resources in the `.res` format, which both
//! lld-link and Microsoft's linker accept as input, so no resource compiler
//! and no further crate is needed. `tools/check_pe.py` reads them back from
//! the finished programs in CI.
//!
//! The manifest asks for `asInvoker`, which is how the programs started
//! without one. What it changes:
//!
//! - Windows does not redirect writes of the 32-bit build to protected places
//!   into the user's VirtualStore, where they would seem to work. It does this
//!   only for 32-bit programs whose manifest names no execution level.
//! - Windows ignores a file `<program>.exe.manifest` next to the program.
//!
//! It has no `longPathAware`, `activeCodePage`, `supportedOS`, DPI or Common
//! Controls entry. Each of them changes how Windows treats a program that was
//! tested on real hardware without it, and nothing here needs one.
//!
//! wrongta_ui.dll gets neither resource: a DLL needs no execution level, and
//! Windows can look at file versions when it copies the files of a driver.

use std::path::Path;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#;

const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;
/// US English, as Microsoft's linker uses for a manifest it embeds.
const LANGUAGE: u16 = 0x0409;
/// UTF-16, for the strings of the version information.
const CODE_PAGE: u16 = 1200;

/// Link both resources into the program `name`.exe of the package that is
/// being built. Does nothing for targets without Microsoft's linker format.
///
/// Windows shows `description` in the Task Manager and in the file's
/// properties.
pub fn embed(name: &str, description: &str) {
    // Not for every changed file of the package. A change to this file rebuilds
    // the build script, and that runs it again as well.
    println!("cargo:rerun-if-changed=build.rs");
    let var = |name: &str| std::env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let version = var("CARGO_PKG_VERSION");
    let number = |part: &str| {
        var(part)
            .parse::<u16>()
            .expect("a version part fits 16 bits")
    };
    let numbers = [
        number("CARGO_PKG_VERSION_MAJOR"),
        number("CARGO_PKG_VERSION_MINOR"),
        number("CARGO_PKG_VERSION_PATCH"),
        0,
    ];
    let pre_release = !var("CARGO_PKG_VERSION_PRE").is_empty();
    let strings = [
        ("FileDescription", description),
        ("FileVersion", &version),
        ("InternalName", name),
        ("OriginalFilename", &format!("{name}.exe")),
        ("ProductName", "Wrongta"),
        ("ProductVersion", &version),
    ];

    // A .res file starts with an empty entry.
    let mut res = entry(0, 0, 0, &[]);
    res.extend(entry(
        RT_VERSION,
        1,
        LANGUAGE,
        &version_info(numbers, pre_release, &strings),
    ));
    // 1 is the ID under which Windows looks for the manifest of a program.
    res.extend(entry(RT_MANIFEST, 1, LANGUAGE, MANIFEST.as_bytes()));
    let path = Path::new(&var("OUT_DIR")).join("resources.res");
    std::fs::write(&path, res).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

/// One entry of a .res file: RESOURCEHEADER and the data, both padded.
fn entry(kind: u16, id: u16, language: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes()); // size of this header
    for number in [kind, id] {
        out.extend(0xFFFFu16.to_le_bytes()); // a number follows, not a name
        out.extend(number.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes()); // data version
    out.extend(0u16.to_le_bytes()); // memory flags, not used since Windows 95
    out.extend(language.to_le_bytes());
    out.extend([0; 8]); // version and characteristics
    out.extend(data);
    pad(&mut out);
    out
}

/// The VS_VERSIONINFO structure.
fn version_info(version: [u16; 4], pre_release: bool, strings: &[(&str, &str)]) -> Vec<u8> {
    const VS_FF_PRERELEASE: u32 = 2;
    const VOS_NT_WINDOWS32: u32 = 0x0004_0004;
    const VFT_APP: u32 = 1;
    let high = u32::from(version[0]) << 16 | u32::from(version[1]);
    let low = u32::from(version[2]) << 16 | u32::from(version[3]);
    let fixed: Vec<u8> = [
        0xFEEF_04BD, // signature
        0x0001_0000, // structure version
        high,
        low, // file version
        high,
        low,  // product version
        0x3F, // the flags that are valid
        if pre_release { VS_FF_PRERELEASE } else { 0 },
        VOS_NT_WINDOWS32,
        VFT_APP,
        0, // subtype
        0,
        0, // date
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();

    let strings: Vec<_> = strings
        .iter()
        .map(|(key, text)| {
            let text = utf16(text);
            // The length of a text is counted in characters.
            node(key, 1, text.len() as u16 / 2, &text, &[])
        })
        .collect();
    let table = node(
        &format!("{LANGUAGE:04X}{CODE_PAGE:04X}"),
        1,
        0,
        &[],
        &strings,
    );
    let translation = [LANGUAGE.to_le_bytes(), CODE_PAGE.to_le_bytes()].concat();
    let children = [
        node("StringFileInfo", 1, 0, &[], &[table]),
        node(
            "VarFileInfo",
            1,
            0,
            &[],
            &[node("Translation", 0, 4, &translation, &[])],
        ),
    ];
    node("VS_VERSION_INFO", 0, fixed.len() as u16, &fixed, &children)
}

/// The layout that all parts of the version information share.
fn node(key: &str, text: u16, value_len: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 2]; // the length, filled in below
    out.extend(value_len.to_le_bytes());
    out.extend(text.to_le_bytes());
    out.extend(utf16(key));
    pad(&mut out);
    out.extend(value);
    for child in children {
        pad(&mut out);
        out.extend(child);
    }
    let len = u16::try_from(out.len()).expect("the version information is small");
    out[..2].copy_from_slice(&len.to_le_bytes());
    out
}

/// NUL-terminated UTF-16.
fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}
