//! Windows Credential Manager backend (`CredWriteW` & co.).
//!
//! All `unsafe` is confined to this file. Plaintext buffers are zeroed after use.

use std::ptr;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    ERROR_NOT_FOUND, FILETIME, GetLastError, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_MAX_USERNAME_LENGTH, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use zeroize::{Zeroize, Zeroizing};

use crate::error::{Result, SecretError};
use crate::key::{SecretKey, check_test_prefix, default_prefix, validate_name};
use crate::store::{SecretEntry, SecretStore};

/// Serializes writes and deletes within the process. The Credential Manager loses updates when
/// several threads change credentials at the same moment (a delete reports success but the entry
/// is back afterwards); found by the integration tests running in parallel threads.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Holds the in-process lock and the named mutex (see [`write_lock`]).
struct StoreLock {
    _local: MutexGuard<'static, ()>,
    named: Option<HANDLE>,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        if let Some(h) = self.named {
            // SAFETY: the mutex was acquired by this thread in `write_lock`; a guard never leaves it.
            unsafe { ReleaseMutex(h) };
        }
    }
}

/// Process-wide handle of the named mutex (`None` if it could not be created). Never closed.
fn named_mutex() -> Option<HANDLE> {
    static HANDLE_VALUE: OnceLock<usize> = OnceLock::new();
    let raw = *HANDLE_VALUE.get_or_init(|| {
        let name = wide("Local\\tangram-credential-store");
        // SAFETY: `name` is NUL-terminated; no security attributes, not initially owned.
        let h = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        h as usize
    });
    (raw != 0).then_some(raw as HANDLE)
}

/// Serializes access to the credential store. The in-process mutex covers threads; the named mutex also
/// covers other processes of the same user (a second Tangram window, parallel test runs): the Credential
/// Manager loses updates and shows deleted entries when several processes change credentials at the same
/// moment.
fn write_lock() -> StoreLock {
    let local = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let named = named_mutex().and_then(|h| {
        // SAFETY: `h` is a valid mutex handle that lives for the whole process. A wait that fails or times
        // out (30 s) falls back to the in-process lock only; an abandoned mutex is owned by us as well.
        let r = unsafe { WaitForSingleObject(h, 30_000) };
        (r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then_some(h)
    });
    StoreLock {
        _local: local,
        named,
    }
}

/// [`SecretStore`] backed by the Windows Credential Manager (generic credentials, persisted
/// per user and machine).
#[derive(Debug, Clone)]
pub struct WindowsStore {
    prefix: String,
}

impl Default for WindowsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsStore {
    /// Store with the default prefix (`tangram:` or the `TANGRAM_HOME`-derived dev prefix).
    pub fn new() -> Self {
        Self {
            prefix: default_prefix(),
        }
    }

    /// Store with an explicit prefix, for tests. The production prefix `tangram:` is refused
    /// so that tests can never touch the user's entries.
    pub fn with_prefix(prefix: &str) -> Result<Self> {
        check_test_prefix(prefix)?;
        Ok(Self {
            prefix: prefix.to_owned(),
        })
    }

    /// The target-name prefix in use.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    fn read_raw(&self, key: &SecretKey) -> Result<Option<(Zeroizing<String>, String)>> {
        let target = wide(&key.target_name(&self.prefix));
        let mut cred: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is a NUL-terminated UTF-16 buffer that outlives the call; `cred` is a
        // valid out-pointer. On success the returned buffer is released with `CredFree` below.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
        if ok == 0 {
            return match last_error() {
                ERROR_NOT_FOUND => Ok(None),
                code => Err(SecretError::Os { code }),
            };
        }
        // SAFETY: on success `cred` points to a valid CREDENTIALW until `CredFree`.
        let result = unsafe {
            let c = &*cred;
            let units = (c.CredentialBlobSize / 2) as usize;
            let value = if units == 0 || c.CredentialBlob.is_null() {
                Zeroizing::new(String::new())
            } else {
                // SAFETY: the blob holds `CredentialBlobSize` bytes; it is u8-aligned only, so
                // copy into an aligned buffer first.
                let mut buf: Zeroizing<Vec<u16>> = Zeroizing::new(vec![0u16; units]);
                ptr::copy_nonoverlapping(
                    c.CredentialBlob,
                    buf.as_mut_ptr().cast::<u8>(),
                    units * 2,
                );
                Zeroizing::new(String::from_utf16_lossy(&buf))
            };
            let description = wide_ptr_to_string(c.UserName);
            // Wipe the plaintext in the OS-allocated buffer before releasing it.
            if !c.CredentialBlob.is_null() {
                ptr::write_bytes(c.CredentialBlob, 0, c.CredentialBlobSize as usize);
            }
            (value, description)
        };
        // SAFETY: `cred` was returned by CredReadW and is freed exactly once.
        unsafe { CredFree(cred.cast()) };
        Ok(Some(result))
    }

    fn write(&self, key: &SecretKey, value: &str, description: &str) -> Result<()> {
        key.validate(&self.prefix)?;
        let blob: Zeroizing<Vec<u16>> = Zeroizing::new(value.encode_utf16().collect());
        let max = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;
        let bytes = blob.len() * 2;
        if bytes > max {
            return Err(SecretError::ValueTooLarge { max_bytes: max });
        }
        let mut target = wide(&key.target_name(&self.prefix));
        let desc: String = description
            .chars()
            .take((CRED_MAX_USERNAME_LENGTH as usize) / 2)
            .collect();
        let desc = truncate_units(&desc, CRED_MAX_USERNAME_LENGTH as usize);
        let mut user = wide(&desc);
        // SAFETY: CREDENTIALW is plain data; all-zero is a valid initial value.
        let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
        cred.Type = CRED_TYPE_GENERIC;
        cred.TargetName = target.as_mut_ptr();
        cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
        cred.CredentialBlobSize = bytes as u32;
        cred.CredentialBlob = if bytes == 0 {
            ptr::null_mut()
        } else {
            blob.as_ptr().cast_mut().cast::<u8>()
        };
        if !desc.is_empty() {
            cred.UserName = user.as_mut_ptr();
        }
        let _guard = write_lock();
        // SAFETY: `cred` and every buffer it points to (target, user, blob) outlive the call;
        // CredWriteW copies the data and does not write through the pointers.
        let ok = unsafe { CredWriteW(&cred, 0) };
        user.zeroize();
        if ok == 0 {
            return Err(SecretError::Os { code: last_error() });
        }
        Ok(())
    }
}

impl SecretStore for WindowsStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Zeroizing<String>>> {
        Ok(self.read_raw(key)?.map(|(v, _)| v))
    }

    fn set(&self, key: &SecretKey, value: &str, description: &str) -> Result<()> {
        self.write(key, value, description)
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        let target = wide(&key.target_name(&self.prefix));
        let _guard = write_lock();
        // The store sometimes reports a successful delete although the entry is still there
        // for a moment (seen with many quick writes): confirm by a read and repeat. The budget is time, not a
        // count: on a loaded machine 20 quick attempts were over within a fraction of a second.
        delete_confirmed(
            std::time::Duration::from_secs(5),
            || {
                // SAFETY: `target` is a NUL-terminated UTF-16 buffer that outlives the call.
                let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
                if ok != 0 {
                    return Ok(());
                }
                match last_error() {
                    ERROR_NOT_FOUND => Ok(()),
                    code => Err(SecretError::Os { code }),
                }
            },
            || matches!(self.read_raw(key), Ok(Some(_))),
        )
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        validate_name(to)?;
        let from = SecretKey::Named(from.to_owned());
        let to = SecretKey::Named(to.to_owned());
        let Some((value, description)) = self.read_raw(&from)? else {
            return Err(SecretError::NotFound);
        };
        if from == to {
            return Ok(());
        }
        if self.read_raw(&to)?.is_some() {
            return Err(SecretError::AlreadyExists);
        }
        self.write(&to, &value, &description)?;
        // If this fails the copy stays: the store may drop the old entry a moment later, and then the copy is
        // the only one left. The error is shown, the list shows both entries, and nothing is lost.
        self.delete(&from)
    }

    fn list(&self) -> Result<Vec<SecretEntry>> {
        // Enumeration must not overlap a write, and it can still show an entry whose delete
        // just returned (observed under concurrency): every candidate is confirmed by a read.
        let _guard = write_lock();
        let filter = wide(&format!("{}*", self.prefix));
        let mut count: u32 = 0;
        let mut creds: *mut *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated and outlives the call; out-pointers are valid.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds) };
        if ok == 0 {
            return match last_error() {
                ERROR_NOT_FOUND => Ok(Vec::new()),
                code => Err(SecretError::Os { code }),
            };
        }
        let mut out = Vec::new();
        for i in 0..count as usize {
            // SAFETY: on success `creds` points to `count` valid pointers until `CredFree`.
            // Only metadata is read; the blob is never touched.
            let c = unsafe { &**creds.add(i) };
            if c.Type != CRED_TYPE_GENERIC {
                continue;
            }
            // SAFETY: TargetName/UserName are NUL-terminated or null.
            let (target, description) = unsafe {
                (
                    wide_ptr_to_string(c.TargetName),
                    wide_ptr_to_string(c.UserName),
                )
            };
            if let Some(key) = SecretKey::parse_target(&self.prefix, &target)
                && matches!(self.read_raw(&key), Ok(Some(_)))
            {
                out.push(SecretEntry {
                    key,
                    description,
                    modified: filetime_to_system(&c.LastWritten),
                });
            }
        }
        // SAFETY: `creds` was returned by CredEnumerateW and is freed exactly once.
        unsafe { CredFree(creds.cast()) };
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
}

fn last_error() -> u32 {
    // SAFETY: trivial thread-local query.
    unsafe { GetLastError() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Truncates to at most `max_units` UTF-16 units without splitting a character.
fn truncate_units(s: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in s.chars() {
        units += ch.len_utf16();
        if units > max_units {
            break;
        }
        out.push(ch);
    }
    out
}

/// # Safety
/// `p` must be null or point to a NUL-terminated UTF-16 string.
unsafe fn wide_ptr_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: guaranteed by the caller; we stop at the terminator.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

fn filetime_to_system(ft: &FILETIME) -> Option<SystemTime> {
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    // 100 ns ticks since 1601-01-01; Unix epoch is 11_644_473_600 s later.
    let secs = (ticks / 10_000_000).checked_sub(11_644_473_600)?;
    Some(UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_nanos((ticks % 10_000_000) * 100))
}

/// Deletes with `delete_once` until `still_there` says the entry is gone, for at most `budget`. The store
/// sometimes reports a successful delete although the entry stays for a moment, so it is confirmed by a read.
/// An entry that stays is an error: the caller must not believe it is gone.
fn delete_confirmed(
    budget: std::time::Duration,
    mut delete_once: impl FnMut() -> Result<()>,
    mut still_there: impl FnMut() -> bool,
) -> Result<()> {
    let give_up = std::time::Instant::now() + budget;
    for attempt in 0.. {
        delete_once()?;
        if !still_there() {
            return Ok(());
        }
        if std::time::Instant::now() >= give_up {
            break;
        }
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    Err(SecretError::StillPresent)
}

#[cfg(test)]
mod delete_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn an_entry_that_stays_is_an_error() {
        let mut calls = 0;
        let r = delete_confirmed(
            Duration::from_millis(50),
            || {
                calls += 1;
                Ok(())
            },
            || true,
        );
        assert_eq!(r, Err(SecretError::StillPresent));
        assert!(calls > 1, "tried again until the budget was used");
    }

    #[test]
    fn an_entry_that_goes_after_a_moment_is_deleted() {
        let mut reads = 0;
        let r = delete_confirmed(
            Duration::from_secs(5),
            || Ok(()),
            || {
                reads += 1;
                reads < 3
            },
        );
        assert_eq!(r, Ok(()));
    }

    #[test]
    fn an_error_of_the_store_is_passed_on() {
        let r = delete_confirmed(
            Duration::from_secs(5),
            || Err(SecretError::Os { code: 5 }),
            || false,
        );
        assert_eq!(r, Err(SecretError::Os { code: 5 }));
    }
}
