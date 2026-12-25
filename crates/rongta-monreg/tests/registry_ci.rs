//! These tests remove the old Ports store and clean secret settings in the
//! shared printer monitor. They write to HKLM only with WRONGTA_REGISTRY_IT=1
//! on the elevated Windows runner. Each test fails if elevation is missing
//! or its store already exists. Separate probes and link targets allow both
//! tests to run in parallel.
#![cfg(windows)]

use std::ptr::{null, null_mut};

use rongta_monreg::legacy::{Removal, RemovalError};
use rongta_monreg::{registry, MONITOR_KEY};
use rongta_usb::OptInError;
use windows_sys::Win32::Foundation::{LocalFree, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
    RegSetKeySecurity, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_CREATE_LINK, KEY_READ,
    KEY_SET_VALUE, KEY_WOW64_64KEY, REG_LINK, REG_OPTION_CREATE_LINK, REG_OPTION_NON_VOLATILE,
    REG_OPTION_OPEN_LINK, REG_SZ, REG_CREATED_NEW_KEY,
};

const ROOT: &str = r"SOFTWARE\wrongta";
const PORTS: &str = r"SOFTWARE\wrongta\Ports";
const TARGET: &str = r"SOFTWARE\wrongta-registry-it-target";
/// A record below Ports, and the keys below Ports this test makes links.
const RECORD: &str = r"SOFTWARE\wrongta\Ports\RongtaUSB PORT:SN-1";
const LINKED_RECORD: &str = r"SOFTWARE\wrongta\Ports\Linked";
const LINKED_SETTINGS: &str = r"SOFTWARE\wrongta\Ports\RongtaUSB PORT:SN-1\Settings";

#[link(name = "ntdll")]
extern "system" {
    /// Deletes the key behind an open handle, also a registry link itself
    /// (opened with REG_OPTION_OPEN_LINK), without following it.
    fn NtDeleteKey(key: HKEY) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key handle, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(path: &str, options: u32, access: u32) -> Result<Key, u32> {
    let p = wide(path);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path, valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, p.as_ptr(), options, access | KEY_WOW64_64KEY, &mut key)
    };
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(rc)
    }
}

fn exists(path: &str) -> bool {
    match open(path, REG_OPTION_OPEN_LINK, KEY_READ) {
        Ok(_) => true,
        Err(rc) if rc == ERROR_FILE_NOT_FOUND => false,
        Err(rc) => panic!("cannot open HKLM\\{path}: {rc}"),
    }
}

fn create(path: &str, options: u32, access: u32) -> Key {
    let p = wide(path);
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    // SAFETY: The path is NUL-terminated and both output pointers are valid.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            p.as_ptr(),
            0,
            null(),
            options,
            access | KEY_WOW64_64KEY,
            null(),
            &mut key,
            &mut disposition,
        )
    };
    assert_eq!(rc, ERROR_SUCCESS, "cannot create HKLM\\{path}");
    let key = Key(key);
    assert_eq!(disposition, REG_CREATED_NEW_KEY, "HKLM\\{path} already exists.");
    key
}

fn set_sz(key: &Key, name: &str, value: &str) {
    let n = wide(name);
    let v = wide(value);
    // SAFETY: valid key, NUL-terminated name, data of the given length.
    let rc = unsafe {
        RegSetValueExW(key.0, n.as_ptr(), 0, REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32)
    };
    assert_eq!(rc, ERROR_SUCCESS, "cannot set {name}");
}

fn get_sz(path: &str, name: &str) -> Option<String> {
    let key = open(path, 0, KEY_READ).ok()?;
    let n = wide(name);
    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let mut kind = 0u32;
    // SAFETY: valid key, NUL-terminated name, buffer of `size` bytes.
    let rc = unsafe {
        RegQueryValueExW(key.0, n.as_ptr(), null(), &mut kind, buf.as_mut_ptr().cast(), &mut size)
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize / 2).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').to_string())
}

/// The raw bytes of a value (any type), `None` when it is missing.
fn get_raw(path: &str, name: &str) -> Option<Vec<u8>> {
    let key = open(path, 0, KEY_READ).ok()?;
    let n = wide(name);
    let mut buf = vec![0u8; 8192];
    let mut size = buf.len() as u32;
    // SAFETY: valid key, NUL-terminated name, buffer of `size` bytes.
    let rc = unsafe {
        RegQueryValueExW(key.0, n.as_ptr(), null(), null_mut(), buf.as_mut_ptr(), &mut size)
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    buf.truncate(size as usize);
    Some(buf)
}

fn delete_tree(path: &str) {
    let p = wide(path);
    // SAFETY: NUL-terminated path below HKLM. Only called for keys this
    // test created; a link at `path` is removed by delete_link first.
    let rc = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, p.as_ptr()) };
    if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
        eprintln!("registry_ci cleanup: cannot delete HKLM\\{path}: {rc}");
    }
}

/// Delete the key at `path` itself through a no-follow handle: a registry
/// link is removed without touching its target. (A normal key with sub keys
/// cannot be deleted this way; delete_tree removes it afterwards.)
fn delete_link(path: &str) {
    if let Ok(key) = open(path, REG_OPTION_OPEN_LINK, KEY_ALL_ACCESS) {
        // SAFETY: an open handle of the link key itself.
        let status = unsafe { NtDeleteKey(key.0) };
        if status < 0 {
            eprintln!("registry_ci cleanup: NtDeleteKey(HKLM\\{path}) failed: {status:#x}");
        }
    }
}

fn is_elevated(probe: &str) -> bool {
    // Creating a key directly below HKLM\SOFTWARE needs administrator rights.
    let mut disposition = 0u32;
    let p = wide(probe);
    let mut key: HKEY = null_mut();
    // SAFETY: as in `create`.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            p.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            null(),
            &mut key,
            &mut disposition,
        )
    };
    if rc != ERROR_SUCCESS {
        return false;
    }
    drop(Key(key));
    assert_eq!(disposition, REG_CREATED_NEW_KEY, "The elevation probe already exists.");
    delete_tree(probe);
    true
}

/// Removes everything this test created, also after a failed assertion.
struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        // Links first, so that deleting the tree cannot reach their target.
        for link in [LINKED_SETTINGS, LINKED_RECORD, PORTS] {
            delete_link(link);
        }
        delete_tree(ROOT);
        delete_tree(TARGET);
    }
}

fn opt_in_id() -> (u16, u16) {
    use rongta_usb::usb_ids::{KNOWN_USB_PRINTER_IDS, RONGTA_USB_PRINTER_IDS};
    *KNOWN_USB_PRINTER_IDS
        .iter()
        .find(|id| !RONGTA_USB_PRINTER_IDS.contains(id))
        .expect("a known non-Rongta USB ID to opt in")
}

#[test]
fn the_real_removal_deletes_only_ports_and_refuses_a_link() {
    if std::env::var("WRONGTA_REGISTRY_IT").as_deref() != Ok("1") {
        eprintln!("registry_ci: WRONGTA_REGISTRY_IT is not 1, nothing done (CI only)");
        return;
    }
    assert!(is_elevated(r"SOFTWARE\wrongta-registry-it-probe"), "This test requires elevation.");
    assert!(!exists(ROOT), "HKLM\\{ROOT} already exists: a real store is never touched by this test");
    assert!(!exists(TARGET), "HKLM\\{TARGET} already exists");
    let _cleanup = Cleanup;

    // The root as the program creates it (STORE_SDDL), with its one value.
    let id = opt_in_id();
    registry::save_opt_in_ids(&[id]).expect("save_opt_in_ids creates the trusted root");
    let opt_in = rongta_usb::usb_ids::OPT_IN_VALUE;
    let root_before = registry::store_root_report().unwrap().expect("root exists");
    assert!(root_before.0, "the root the program created must be trusted: {}", root_before.1);
    assert!(exists(ROOT));

    // Case 1: Ports with two records as development builds wrote them, one
    // with a plaintext Wi-Fi key.
    for (rec, usb, wifi) in [
        ("RongtaUSB PORT:ID-gd100000000000001", "USB001", Some("hunter2-plaintext")),
        ("RongtaUSB PORT:ID-gd1000000000a0002", "USB003", None),
    ] {
        let record = create(&format!(r"{PORTS}\{rec}"), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&record, "UsbPort", usb);
        let settings = create(&format!(r"{PORTS}\{rec}\Settings"), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&settings, "density", "8");
        if let Some(key) = wifi {
            set_sz(&settings, "wifi_key", key);
        }
    }
    assert_eq!(
        registry::legacy_ports_report().unwrap().map(|r| r.len()),
        Some(2)
    );
    let multi_sz_before = registry::store_root_report().unwrap();
    let opt_in_before = get_raw(ROOT, opt_in);
    assert!(opt_in_before.is_some(), "the opt-in value was written");
    match registry::remove_legacy_ports() {
        Ok(Removal::Removed(records)) => assert_eq!(records.len(), 2, "{records:?}"),
        other => panic!("expected Removed with 2 records, got {other:?}"),
    }
    assert!(!exists(PORTS), "Ports must be gone");
    assert!(exists(ROOT), "the root must stay");
    assert_eq!(registry::store_root_report().unwrap(), multi_sz_before, "root owner and DACL unchanged");
    // The opt-in value survives, byte for byte.
    assert_eq!(get_raw(ROOT, opt_in), opt_in_before, "the opt-in value must survive");
    // A second call is a no-op.
    assert!(matches!(registry::remove_legacy_ports(), Ok(Removal::Absent)));
    assert!(exists(ROOT));

    // Case 2: Ports is a registry link to another key: refused, the target
    // untouched, the link left in place (and removed by this test).
    {
        let target = create(TARGET, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&target, "keep", "me");
        let sub = create(&format!(r"{TARGET}\Child"), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&sub, "keep", "me too");
    }
    create_link(PORTS, TARGET);
    assert_eq!(get_sz(TARGET, "keep").as_deref(), Some("me"));
    let refused = registry::remove_legacy_ports();
    assert!(
        matches!(refused, Err(RemovalError::Link(_))),
        "a link must be refused, got {refused:?}"
    );
    assert!(exists(PORTS), "the link is left alone");
    assert_eq!(get_sz(TARGET, "keep").as_deref(), Some("me"), "target value untouched");
    assert_eq!(get_sz(&format!(r"{TARGET}\Child"), "keep").as_deref(), Some("me too"), "target sub key untouched");
    assert!(exists(ROOT));

    delete_link(PORTS);
    assert!(!exists(PORTS), "this test removed its link");
    a_link_or_a_deeper_key_below_ports_is_refused();
    delete_tree(PORTS);
    the_stored_ids_are_read_or_refused_with_a_reason(id);
    an_untrusted_root_is_not_used(id);
    delete_tree(PORTS);
    eprintln!(
        "registry_ci: real removal, root kept, no-op second call, links, deeper keys and an \
         untrusted root refused, reading of the allowed IDs: all checked"
    );
}

/// Case 3: a link below Ports, or a key deeper than earlier versions wrote,
/// stops the removal before anything is deleted.
fn a_link_or_a_deeper_key_below_ports_is_refused() {
    let new_key = |path: &str| create(path, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
    set_sz(&new_key(RECORD), "UsbPort", "USB001");
    let untouched = || {
        assert_eq!(get_sz(RECORD, "UsbPort").as_deref(), Some("USB001"), "nothing is deleted");
        assert_eq!(get_sz(TARGET, "keep").as_deref(), Some("me"), "target value untouched");
        let child = format!(r"{TARGET}\Child");
        assert_eq!(get_sz(&child, "keep").as_deref(), Some("me too"), "target sub key untouched");
    };
    for (link, shown) in [
        (LINKED_RECORD, r"Ports\Linked"),
        (LINKED_SETTINGS, r"Ports\RongtaUSB PORT:SN-1\Settings"),
    ] {
        create_link(link, TARGET);
        match registry::remove_legacy_ports() {
            Err(RemovalError::Link(what)) => assert_eq!(what, shown),
            other => panic!("the link {shown} must be refused, got {other:?}"),
        }
        untouched();
        assert!(exists(link), "the link is left alone");
        delete_link(link);
        assert!(!exists(link), "this test removed its link");
        untouched();
    }

    drop(new_key(&format!(r"{RECORD}\Settings\Deep")));
    let refused = registry::remove_legacy_ports();
    assert!(matches!(refused, Err(RemovalError::Unexpected(_))), "{refused:?}");
    assert!(exists(&format!(r"{RECORD}\Settings\Deep")));
    untouched();
}

/// Case 4: what the programs read back is what was stored, and a value that
/// cannot be used gives a reason and no ID.
fn the_stored_ids_are_read_or_refused_with_a_reason(id: (u16, u16)) {
    let opt_in = rongta_usb::usb_ids::OPT_IN_VALUE;
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Ok(vec![id]));
    let root = open(ROOT, 0, KEY_ALL_ACCESS).expect("the root is open to administrators");
    set_sz(&root, opt_in, "04B8:0202");
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Err(OptInError::WrongType));
    set_sz(&root, opt_in, &"x".repeat(rongta_usb::usb_ids::MAX_OPT_IN_BYTES));
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Err(OptInError::TooLarge));
    assert_eq!(rongta_usb::opted_in_usb_ids(), Vec::new());
    registry::save_opt_in_ids(&[]).expect("an empty list removes the value");
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Ok(Vec::new()));
    registry::save_opt_in_ids(&[id]).unwrap();
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Ok(vec![id]));
}

/// Case 5: a root that ordinary users can write is reported and neither
/// used nor changed.
fn an_untrusted_root_is_not_used(id: (u16, u16)) {
    let opt_in = rongta_usb::usb_ids::OPT_IN_VALUE;
    // KEY_READ and KEY_SET_VALUE for Users.
    set_dacl(ROOT, "D:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;0x2001b;;;BU)");
    set_sz(&create(RECORD, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS), "UsbPort", "USB001");
    let before = get_raw(ROOT, opt_in);
    assert!(before.is_some());

    let report = registry::store_root_report().unwrap().expect("root exists");
    assert!(!report.0, "a root that users can write must not be trusted: {}", report.1);
    assert_eq!(rongta_usb::read_opted_in_usb_ids(), Err(OptInError::Untrusted));
    assert_eq!(rongta_usb::opted_in_usb_ids(), Vec::new());
    for ids in [&[id][..], &[]] {
        let refused = registry::save_opt_in_ids(ids).unwrap_err();
        assert_eq!(refused.to_string(), rongta_monreg::untrusted_store_message());
    }
    let refused = registry::remove_legacy_ports();
    assert!(matches!(refused, Err(RemovalError::Io(..))), "{refused:?}");

    assert_eq!(get_raw(ROOT, opt_in), before);
    assert_eq!(get_sz(RECORD, "UsbPort").as_deref(), Some("USB001"));
    assert_eq!(registry::store_root_report().unwrap(), Some(report), "never re-secured");
}

/// Replace the DACL of the key at `path`.
fn set_dacl(path: &str, sddl: &str) {
    let key = open(path, 0, KEY_ALL_ACCESS).expect("the key is open to administrators");
    let sddl_w = wide(sddl);
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: NUL-terminated SDDL and a valid out pointer.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    };
    assert_ne!(ok, 0, "invalid SDDL {sddl}");
    // SAFETY: an open key and a valid descriptor.
    let rc = unsafe { RegSetKeySecurity(key.0, DACL_SECURITY_INFORMATION, sd) };
    // SAFETY: allocated by the conversion with LocalAlloc.
    unsafe { LocalFree(sd) };
    assert_eq!(rc, ERROR_SUCCESS, "cannot set the DACL of HKLM\\{path}");
}

fn create_link(path: &str, target: &str) {
    let link = create(path, REG_OPTION_CREATE_LINK, KEY_ALL_ACCESS | KEY_CREATE_LINK | KEY_SET_VALUE);
    let to: Vec<u16> = format!(r"\REGISTRY\MACHINE\{target}").encode_utf16().collect();
    let n = wide("SymbolicLinkValue");
    // SAFETY: The key is open and REG_LINK uses the target path without a terminator.
    let rc = unsafe {
        RegSetValueExW(link.0, n.as_ptr(), 0, REG_LINK, to.as_ptr().cast(), (to.len() * 2) as u32)
    };
    assert_eq!(rc, ERROR_SUCCESS, "Cannot create the registry link.");
}

const MONITOR_TARGET: &str = r"SOFTWARE\wrongta-monitor-it-target";

struct MonitorCleanup {
    link: String,
    target_created: bool,
}

impl Drop for MonitorCleanup {
    fn drop(&mut self) {
        delete_link(&self.link);
        delete_tree(MONITOR_KEY);
        if self.target_created {
            delete_tree(MONITOR_TARGET);
        }
    }
}

#[test]
fn monitor_cleanup_removes_only_secrets_and_refuses_a_settings_link() {
    if std::env::var("WRONGTA_REGISTRY_IT").as_deref() != Ok("1") {
        return;
    }
    assert!(is_elevated(r"SOFTWARE\wrongta-monitor-it-probe"), "This test requires elevation.");
    assert!(!exists(MONITOR_KEY), "The monitor key already exists.");
    assert!(!exists(MONITOR_TARGET), "The link target already exists.");
    assert_eq!(registry::monitor_secrets_report().unwrap(), None);
    let ports = format!(r"{MONITOR_KEY}\Ports");
    let link = format!(r"{ports}\Linked\Settings");
    drop(create(MONITOR_KEY, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS));
    let mut cleanup = MonitorCleanup { link, target_created: false };
    let records = [("First", "USB001"), ("Second", "USB002")];
    for (name, usb) in records {
        let path = format!(r"{ports}\{name}");
        let record = create(&path, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&record, "UsbPort", usb);
        set_sz(&record, "wifi_key", "outside-settings");
        let settings = create(&format!(r"{path}\Settings"), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
        set_sz(&settings, "density", "8");
        set_sz(&settings, "vendor", "keep");
        if name == "First" {
            set_sz(&settings, "wifi_key", "test-plaintext");
        }
    }
    assert_eq!(registry::monitor_secrets_report().unwrap(), Some(1));
    for expected in [1, 0] {
        let report = registry::remove_monitor_secrets().unwrap();
        assert_eq!((report.records, report.failed), (expected, 0));
        assert_eq!(registry::monitor_secrets_report().unwrap(), Some(0));
        assert!(exists(MONITOR_KEY) && exists(&ports));
        for (name, usb) in records {
            let path = format!(r"{ports}\{name}");
            let settings = format!(r"{path}\Settings");
            assert!(exists(&path) && exists(&settings));
            assert_eq!(get_sz(&path, "UsbPort").as_deref(), Some(usb));
            assert!(get_sz(&path, "wifi_key").as_deref() == Some("outside-settings"));
            assert_eq!(get_sz(&settings, "density").as_deref(), Some("8"));
            assert_eq!(get_sz(&settings, "vendor").as_deref(), Some("keep"));
            assert!(get_raw(&settings, "wifi_key").is_none());
        }
    }

    let target = create(MONITOR_TARGET, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS);
    cleanup.target_created = true;
    set_sz(&target, "wifi_key", "target-plaintext");
    set_sz(&target, "vendor", "keep");
    drop(target);
    drop(create(&format!(r"{ports}\Linked"), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS));
    create_link(&cleanup.link, MONITOR_TARGET);
    assert!(registry::monitor_secrets_report().is_err());
    let report = registry::remove_monitor_secrets().unwrap();
    assert_eq!((report.records, report.failed), (0, 1));
    assert!(report.first_error.unwrap().to_string().contains("registry link"));
    assert!(exists(&cleanup.link));
    assert!(get_sz(MONITOR_TARGET, "wifi_key").as_deref() == Some("target-plaintext"));
    assert_eq!(get_sz(MONITOR_TARGET, "vendor").as_deref(), Some("keep"));
}
