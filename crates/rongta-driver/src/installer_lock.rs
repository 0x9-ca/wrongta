//! One installer at a time.
//!
//! A deployment tool and a user's session can run the installer at the same
//! moment. One run would then delete the staged driver files that the other is
//! about to use, or stop the Print Spooler under it.
//!
//! The lock only prevents that accident. Whatever goes wrong with the lock
//! itself, the installation continues as it would without one.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::Threading::{
    CreateMutexExW, ReleaseMutex, WaitForSingleObject, MUTEX_MODIFY_STATE,
    SYNCHRONIZATION_SYNCHRONIZE,
};

use crate::secure_fs::{kernel_object_owner_is_trusted, security_from_sddl};
use crate::wide::to_wide;

/// `Global`: visible in every session.
const NAME: &str = r"Global\Wrongta-Installer";

/// Owner Administrators, access only for SYSTEM and Administrators.
const SDDL: &str = "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)";

/// Held by the thread that acquired it until it is dropped. Windows lets the
/// same thread acquire it again.
pub(crate) struct InstallerLock(Option<HANDLE>);

impl InstallerLock {
    /// Fails only when another installer holds the lock right now.
    pub(crate) fn acquire() -> Result<Self, String> {
        let Ok(security) = security_from_sddl(SDDL) else {
            return Ok(InstallerLock(None));
        };
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.as_ptr(),
            bInheritHandle: 0,
        };
        let name = to_wide(NAME);
        let access = SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE | READ_CONTROL;
        // SAFETY: valid attributes and a NUL-terminated name.
        let handle = unsafe { CreateMutexExW(&attributes, name.as_ptr(), 0, access) };
        if handle.is_null() {
            return Ok(InstallerLock(None));
        }
        // An abandoned mutex belongs to this thread now: its last holder ended
        // without releasing it.
        // SAFETY: valid mutex handle with SYNCHRONIZE access.
        if unsafe { WaitForSingleObject(handle, 0) } != WAIT_TIMEOUT {
            return Ok(InstallerLock(Some(handle)));
        }
        // Any program can create a mutex with this name first. Only one that
        // an administrator created is another installer.
        let installer = kernel_object_owner_is_trusted(handle);
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(handle) };
        if installer {
            Err(
                "Another Wrongta installation or removal is running, maybe in another user's \
                 session. Nothing was changed. Try again when it has finished."
                    .into(),
            )
        } else {
            Ok(InstallerLock(None))
        }
    }
}

impl Drop for InstallerLock {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            // SAFETY: opened by `acquire` and closed once. The raw handle
            // keeps this type on the thread that owns the mutex.
            unsafe {
                ReleaseMutex(handle);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(test)]
mod on_windows {
    use super::*;

    #[test]
    fn only_one_thread_installs() {
        if !crate::secure_fs::testing::enabled() {
            return;
        }
        let other = || std::thread::spawn(|| InstallerLock::acquire().map(|_| ())).join().unwrap();
        let lock = InstallerLock::acquire().unwrap();
        assert!(lock.0.is_some(), "run these tests as administrator");
        assert!(other().unwrap_err().contains("is running"));
        // The same thread may take it again: one command can do two steps.
        drop(InstallerLock::acquire().unwrap());
        assert!(other().is_err());
        drop(lock);
        other().unwrap();
    }
}
