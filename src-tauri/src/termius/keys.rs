//! The master key Termius keeps in the OS credential store.
//!
//! Termius writes it through Node's `keytar`, so the item's shape is keytar's,
//! not `keyring`'s:
//!
//! * Windows: a generic credential whose target is `Termius/localKey`. keyring's
//!   own naming is different, so the credential is read directly.
//! * macOS: a login-keychain item with service `Termius` and account
//!   `localKey`, which is what keyring-core's Keychain store looks for.
//! * Linux: a Secret Service item with attributes `service`/`account`. keyring's
//!   store looks for `service`/`username`, so the Secret Service is queried
//!   directly. The `service` is the executable's basename: `termius-app` for
//!   the .deb and AppImage packages, `Termius` elsewhere.

use base64::Engine;
use zeroize::Zeroizing;

const KEY_BYTES: usize = 32;

/// Termius's 32-byte master key, base64-decoded and ready for XSalsa20.
pub(super) fn master_key() -> Result<Zeroizing<[u8; KEY_BYTES]>, String> {
    let encoded = read_local_key()?;
    let decoded = Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|e| format!("Termius's master key is not valid base64: {e}"))?,
    );
    let mut key = Zeroizing::new([0u8; KEY_BYTES]);
    if decoded.len() != KEY_BYTES {
        return Err("Termius's master key is not 32 bytes.".to_string());
    }
    key.copy_from_slice(&decoded);
    Ok(key)
}

const MISSING: &str = "Termius's key was not found in the OS credential store. Install Termius, \
     sign in once, and leave \"Remember me\" on.";

// ─── Windows ─────────────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
fn read_local_key() -> Result<Zeroizing<String>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let target: Vec<u16> = "Termius/localKey"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is a NUL-terminated UTF-16 string and `credential` is a
    // valid out parameter. On success Windows allocates the credential and
    // everything it points at in one block, released below with CredFree.
    unsafe {
        CredReadW(
            PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            None,
            &mut credential,
        )
    }
    .map_err(|e| {
        if e.code().0 as u32 == 0x8007_0490 {
            // ERROR_NOT_FOUND, wrapped as HRESULT_FROM_WIN32.
            MISSING.to_string()
        } else {
            format!("Could not read Termius's key from Credential Manager: {e}")
        }
    })?;

    // SAFETY: CredReadW succeeded, so the pointer is valid until CredFree.
    let blob = Zeroizing::new(unsafe {
        if credential.is_null() {
            return Err("Credential Manager returned no Termius credential.".to_string());
        }
        let cred = &*credential;
        if cred.CredentialBlobSize == 0 || cred.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                .to_vec()
        }
    });
    // SAFETY: the allocation came from CredReadW and is freed exactly once.
    unsafe { CredFree(credential.cast()) };

    // keytar stores the JS string as raw UTF-8. Older or third-party writers
    // may have used UTF-16LE, so accept that too.
    if let Ok(text) = std::str::from_utf8(&blob) {
        return Ok(Zeroizing::new(text.to_string()));
    }
    if blob.len() % 2 == 0 {
        let units: Zeroizing<Vec<u16>> = Zeroizing::new(
            blob.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect(),
        );
        if let Ok(text) = String::from_utf16(&units) {
            return Ok(Zeroizing::new(text));
        }
    }
    Err("Termius's key in Credential Manager is neither UTF-8 nor UTF-16.".to_string())
}

// ─── Linux ───────────────────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
fn read_local_key() -> Result<Zeroizing<String>, String> {
    use secret_service::{blocking::SecretService, EncryptionType};
    use std::collections::HashMap;

    let service = SecretService::connect(EncryptionType::Dh)
        .map_err(|e| format!("Could not reach the Secret Service: {e}"))?;

    let attempts = [
        HashMap::from([("service", "termius-app"), ("account", "localKey")]),
        HashMap::from([("service", "Termius"), ("account", "localKey")]),
    ];
    for attributes in attempts {
        let found = match service.search_items(attributes) {
            Ok(found) => found,
            Err(e) => {
                tracing::debug!("Secret Service lookup failed: {e}");
                continue;
            }
        };
        let mut items = found.unlocked;
        items.extend(found.locked);
        for item in items {
            if item.is_locked().unwrap_or(false) && item.unlock().is_err() {
                continue;
            }
            let Ok(secret) = item.get_secret() else {
                continue;
            };
            let secret = Zeroizing::new(secret);
            let Ok(text) = std::str::from_utf8(&secret) else {
                continue;
            };
            if looks_like_master_key(text) {
                return Ok(Zeroizing::new(text.to_string()));
            }
        }
    }
    Err(MISSING.to_string())
}

/// The value keytar stored is base64 of 32 bytes. An item left by another
/// Termius version need not be.
#[cfg(target_os = "linux")]
fn looks_like_master_key(text: &str) -> bool {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .is_ok_and(|decoded| Zeroizing::new(decoded).len() == KEY_BYTES)
}

// ─── macOS ───────────────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
fn read_local_key() -> Result<Zeroizing<String>, String> {
    read_with_keyring()
}

/// keytar's Keychain item and keyring-core's default lookup agree on macOS:
/// generic password, service and account. On other Unixes this is a fallback.
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn read_with_keyring() -> Result<Zeroizing<String>, String> {
    let entry = crate::vault::manager::keychain_entry_in("Termius", "localKey")
        .map_err(|e| format!("The OS keychain is unavailable: {e}"))?;
    entry.get_password().map(Zeroizing::new).map_err(|e| match e {
        keyring_core::Error::NoEntry => MISSING.to_string(),
        other => format!("Could not read Termius's key from the OS keychain: {other}"),
    })
}
