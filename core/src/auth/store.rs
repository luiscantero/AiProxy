use std::io::ErrorKind;
use std::path::PathBuf;

use super::AuthState;
use crate::error::{ProxyError, internal};

pub trait TokenStore: Send + Sync {
    fn load(&self, provider: &str) -> Result<Option<AuthState>, ProxyError>;
    fn save(&self, state: &AuthState) -> Result<(), ProxyError>;
    /// False when there was nothing to delete.
    fn delete(&self, provider: &str) -> Result<bool, ProxyError>;
    fn path(&self, provider: &str) -> PathBuf;
}

/// One file per provider, encrypted for the current Windows user with DPAPI.
pub struct EncryptedStore {
    directory: PathBuf,
}

impl EncryptedStore {
    pub fn new(directory: PathBuf) -> Result<Self, ProxyError> {
        std::fs::create_dir_all(&directory)
            .map_err(|e| internal(format!("Could not create {}: {e}", directory.display())))?;
        Ok(Self { directory })
    }
}

impl TokenStore for EncryptedStore {
    fn load(&self, provider: &str) -> Result<Option<AuthState>, ProxyError> {
        let path = self.path(provider);
        let failed = |e: String| internal(format!("Could not read {}: {e}", path.display()));
        let encrypted = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e.to_string())),
        };
        let json = dpapi::unprotect(&encrypted).map_err(failed)?;
        serde_json::from_slice(&json).map(Some).map_err(|e| failed(e.to_string()))
    }

    fn save(&self, state: &AuthState) -> Result<(), ProxyError> {
        let path = self.path(&state.provider);
        let failed = |e: String| internal(format!("Could not write {}: {e}", path.display()));
        let json = serde_json::to_vec(state).map_err(|e| failed(e.to_string()))?;
        let encrypted = dpapi::protect(&json).map_err(failed)?;
        // Written aside and moved into place, so another process never sees half a file.
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, encrypted)
            .and_then(|()| std::fs::rename(&temporary, &path))
            .map_err(|e| failed(e.to_string()))
    }

    fn delete(&self, provider: &str) -> Result<bool, ProxyError> {
        match std::fs::remove_file(self.path(provider)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(internal(format!("Could not delete {}: {e}", self.path(provider).display()))),
        }
    }

    fn path(&self, provider: &str) -> PathBuf {
        self.directory.join(format!("auth.{provider}.bin"))
    }
}

#[cfg(windows)]
mod dpapi {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        // SAFETY: see `call`; the optional parameters may be null.
        call(data, |input, output| unsafe {
            CryptProtectData(input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, output)
        })
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        // SAFETY: see `call`; the optional parameters may be null.
        call(data, |input, output| unsafe {
            CryptUnprotectData(input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, output)
        })
    }

    fn call(
        data: &[u8],
        operation: impl FnOnce(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32,
    ) -> Result<Vec<u8>, String> {
        let size = u32::try_from(data.len()).map_err(|e| e.to_string())?;
        // DPAPI does not write to its input, although the type asks for a mutable pointer.
        let input = CRYPT_INTEGER_BLOB { cbData: size, pbData: data.as_ptr().cast_mut() };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        if operation(&input, &mut output) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: on success the output is a buffer of `cbData` bytes that the caller must free.
        unsafe {
            let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Ok(result)
        }
    }
}

#[cfg(not(windows))]
mod dpapi {
    const UNSUPPORTED: &str = "the login can only be stored on Windows";

    pub fn protect(_: &[u8]) -> Result<Vec<u8>, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn unprotect(_: &[u8]) -> Result<Vec<u8>, String> {
        Err(UNSUPPORTED.into())
    }
}
