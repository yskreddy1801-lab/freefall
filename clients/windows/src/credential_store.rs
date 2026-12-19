//! Read the current user's explicitly named Generic Credential. Provision,
//! rotate and delete through Windows Credential Manager, never via CLI keys.
//! No enumeration or reading of unrelated credentials.

use std::ffi::OsString;

use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW};
use windows::core::PCWSTR;

// CREDENTIALW documents a 5 * 512 byte maximum credential blob.
const MAX_BLOB: usize = 2560;

fn target(vendor: &str) -> Result<&'static str, String> {
    match vendor {
        "openai" => Ok("Freefall/desktop/provider/openai"),
        "openrouter" => Ok("Freefall/desktop/provider/openrouter"),
        "anthropic" => Ok("Freefall/desktop/provider/anthropic"),
        "gemini" => Ok("Freefall/desktop/provider/gemini"),
        _ => Err("unsupported desktop credential provider".into()),
    }
}

// Generic credentials created by the Windows UI store a UTF-16LE password.
// An optional single terminating NUL is accepted; embedded NUL, non-ASCII,
// whitespace and invalid lengths are refused. No guessing other encodings.
fn decode(blob: &[u8]) -> Result<OsString, String> {
    if blob.is_empty() || blob.len() > MAX_BLOB || blob.len() % 2 != 0 {
        return Err("invalid stored provider credential".into());
    }
    let mut chars = blob.chunks_exact(2);
    let mut key = String::with_capacity(blob.len() / 2);
    while let Some(pair) = chars.next() {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 && chars.len() == 0 {
            break;
        }
        if !(33..=126).contains(&unit) {
            return Err("invalid stored provider credential".into());
        }
        key.push(char::from(unit as u8));
    }
    if key.is_empty() {
        return Err("invalid stored provider credential".into());
    }
    Ok(key.into())
}

struct OwnedCredential(*mut CREDENTIALW);

impl Drop for OwnedCredential {
    fn drop(&mut self) {
        // SAFETY: exactly the allocation returned by a successful CredReadW.
        // Release on every return path, including malformed blob rejection.
        unsafe { CredFree(self.0.cast()) };
    }
}

fn read_named(name: &str) -> Result<OsString, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut raw = std::ptr::null_mut();
    // SAFETY: NUL-terminated target and writable output pointer.
    unsafe { CredReadW(PCWSTR(wide.as_ptr()), CRED_TYPE_GENERIC, None, &mut raw) }
        .map_err(|_| "selected Windows credential is unavailable")?;
    if raw.is_null() {
        return Err("selected Windows credential is unavailable".into());
    }
    let owned = OwnedCredential(raw);
    // SAFETY: the returned credential and blob are valid until CredFree.
    let credential = unsafe { &*owned.0 };
    let len = credential.CredentialBlobSize as usize;
    if credential.Type != CRED_TYPE_GENERIC || credential.CredentialBlob.is_null() || len == 0 || len > MAX_BLOB {
        return Err("invalid stored provider credential".into());
    }
    // SAFETY: checked non-null and bounded length, owned allocation remains live.
    decode(unsafe { std::slice::from_raw_parts(credential.CredentialBlob, len) })
}

pub(crate) fn read(vendor: &str) -> Result<OsString, String> {
    read_named(target(vendor)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::Credentials::{CRED_PERSIST_SESSION, CredDeleteW, CredWriteW};
    use windows::core::PWSTR;

    fn bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn strict_credential_encoding_and_namespace() {
        assert_eq!(decode(&bytes("test-only-credential")).unwrap(), "test-only-credential");
        assert_eq!(
            decode(&bytes("test-only-credential\0")).unwrap(),
            "test-only-credential"
        );
        for invalid in ["", "\0", "bad key", "é", "a\0b", "a\0\0"] {
            assert!(decode(&bytes(invalid)).is_err());
        }
        assert!(decode(&[1]).is_err());
        assert!(decode(&vec![65; MAX_BLOB + 2]).is_err());
        assert_eq!(target("openai").unwrap(), "Freefall/desktop/provider/openai");
        assert!(target("other").is_err());
    }

    #[test]
    fn credential_manager_roundtrip_in_unique_test_namespace() {
        // No real provider credential is modified. A session-only test entry
        // is deleted even if a later assertion panics.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("Freefall/test/{}/{nonce}", std::process::id());
        let mut wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut blob = bytes("test-only-credential");
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(wide.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_SESSION,
            ..Default::default()
        };
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // SAFETY: unique test target, valid NUL-terminated string.
                let _ = unsafe { CredDeleteW(PCWSTR(self.0.as_ptr()), CRED_TYPE_GENERIC, None) };
            }
        }
        assert!(read_named(&name).is_err());
        // SAFETY: credential's buffers remain valid through the write.
        unsafe { CredWriteW(&credential, 0) }.expect("write isolated test credential");
        let cleanup = Cleanup(wide);
        assert_eq!(read_named(&name).unwrap(), "test-only-credential");
        drop(cleanup);
        assert!(read_named(&name).is_err());
    }
}
