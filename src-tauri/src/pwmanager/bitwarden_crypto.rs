//! The Bitwarden vault encryption, as far as Reach needs it to read a login
//! item: the master key, the user key, organization keys, item keys, and
//! the encrypted strings ("EncString") every field is stored as.
//!
//! The key chain is:
//!
//! 1. The **master key**: the KDF (PBKDF2-SHA256, or Argon2id) of the master
//!    password, with the account's salt (its email address, lower case).
//! 2. The **stretched master key**: 32 bytes of encryption key and 32 of MAC
//!    key, expanded from the master key with HKDF-SHA256 ("enc", "mac").
//! 3. The **user key** (64 bytes): the account's `Key`, an EncString
//!    decrypted with the stretched master key. If its MAC does not verify,
//!    the master password is wrong.
//! 4. The account's **RSA private key**: the `PrivateKey` EncString,
//!    decrypted with the user key. It decrypts the **organization keys**
//!    (RSA-OAEP), which an item shared with an organization is encrypted with.
//! 5. An item can have its own **item key**, an EncString decrypted with the
//!    user key or the organization key. Its fields are then encrypted with it.
//!
//! Only two EncString types are accepted:
//!
//! - Type 2, `2.<iv>|<data>|<mac>`: AES-256-CBC with PKCS#7 padding, and
//!   HMAC-SHA256 over the IV and the data. The MAC is checked, in constant
//!   time, before anything is decrypted.
//! - Types 3 and 4, `3.<data>` / `4.<data>`: RSA-OAEP with SHA-256 or SHA-1,
//!   for organization keys only.
//!
//! Type 0 (AES-CBC without a MAC) is refused: without a MAC, a server could
//! change the data without Reach noticing. Types 5 and 6 (RSA with a MAC) are
//! deprecated and refused.
//!
//! Every key and every decrypted value is wiped when dropped.

use aes::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyIvInit};
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Oaep, PrivateKey};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;
type HmacSha256 = Hmac<Sha256>;

/// The longest EncString Reach decodes. A vault item's longest field (notes)
/// is limited to 10,000 characters encrypted; an item key or an RSA key is
/// much shorter. The limit keeps a server from making Reach decode
/// gigabytes.
const MAX_ENC_STRING_CHARS: usize = 1024 * 1024;

fn b64(data: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map(Zeroizing::new)
        .map_err(|_| "an encrypted value is not valid base64".to_string())
}

// ---------------------------------------------------------------------------
// Keys

/// A 64-byte symmetric key: 32 bytes for AES-256, 32 for HMAC-SHA256.
#[derive(Clone)]
pub struct SymKey {
    enc: Zeroizing<[u8; 32]>,
    mac: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for SymKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SymKey(<redacted>)")
    }
}

impl SymKey {
    /// A key from its 64 bytes (a decrypted user, organization or item key).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() != 64 {
            return Err(format!("a key has {} bytes, not 64", bytes.len()));
        }
        let mut enc = Zeroizing::new([0u8; 32]);
        let mut mac = Zeroizing::new([0u8; 32]);
        enc.copy_from_slice(&bytes[..32]);
        mac.copy_from_slice(&bytes[32..]);
        Ok(Self { enc, mac })
    }

    /// The stretched master key: HKDF-Expand (no extract step) of the master
    /// key with the infos "enc" and "mac".
    pub fn stretch(master_key: &[u8; 32]) -> Self {
        let hk = hkdf::Hkdf::<Sha256>::from_prk(master_key).expect("a 32-byte PRK is long enough");
        let mut enc = Zeroizing::new([0u8; 32]);
        let mut mac = Zeroizing::new([0u8; 32]);
        hk.expand(b"enc", &mut enc[..]).expect("32 bytes is a valid HKDF length");
        hk.expand(b"mac", &mut mac[..]).expect("32 bytes is a valid HKDF length");
        Self { enc, mac }
    }

    /// Decrypt a type 2 EncString with this key.
    pub fn decrypt(&self, enc_string: &str) -> Result<Zeroizing<Vec<u8>>, String> {
        let parsed = EncString::parse(enc_string)?;
        let EncString::AesCbcHmac { iv, data, mac } = parsed else {
            return Err("an encrypted value is not of type 2 (AES-CBC with HMAC)".into());
        };
        let mut hmac = <HmacSha256 as KeyInit>::new_from_slice(&self.mac[..]).expect("HMAC takes a key of any length");
        hmac.update(&iv);
        hmac.update(&data);
        hmac.verify_slice(&mac).map_err(|_| MAC_MISMATCH.to_string())?;
        let mut buf = data;
        let decryptor = Aes256CbcDec::new_from_slices(&self.enc[..], &iv)
            .map_err(|_| "an encrypted value has an IV of the wrong length".to_string())?;
        let len = decryptor
            .decrypt_padded::<Pkcs7>(&mut buf)
            .map_err(|_| "an encrypted value has bad padding".to_string())?
            .len();
        buf.truncate(len);
        Ok(buf)
    }

    /// Decrypt a type 2 EncString that holds UTF-8 text.
    pub fn decrypt_string(&self, enc_string: &str) -> Result<Zeroizing<String>, String> {
        let bytes = self.decrypt(enc_string)?;
        match std::str::from_utf8(&bytes) {
            Ok(text) => Ok(Zeroizing::new(text.to_owned())),
            Err(_) => Err("a decrypted value is not valid text".into()),
        }
    }

    /// Decrypt a type 2 EncString that holds another 64-byte key.
    pub fn decrypt_key(&self, enc_string: &str) -> Result<SymKey, String> {
        SymKey::from_bytes(&self.decrypt(enc_string)?)
    }
}

/// The error text of a MAC that does not verify. With the stretched master
/// key, it means that the master password is wrong.
pub const MAC_MISMATCH: &str = "an encrypted value failed its integrity check";

/// The account's RSA private key, from its decrypted PKCS#8 DER form.
pub fn rsa_private_key(der: &[u8]) -> Result<PrivateKey, String> {
    PrivateKey::from_pkcs8_der(der).map_err(|_| "the account's private key could not be read".to_string())
}

/// Decrypt an organization key: a type 3 or 4 EncString, RSA-OAEP with the
/// account's private key.
pub fn decrypt_org_key(private_key: &PrivateKey, enc_string: &str) -> Result<SymKey, String> {
    let bytes = match EncString::parse(enc_string)? {
        EncString::RsaOaepSha256(data) => private_key.decrypt(Oaep::<Sha256>::new(), &data),
        EncString::RsaOaepSha1(data) => private_key.decrypt(Oaep::<sha1::Sha1>::new(), &data),
        EncString::AesCbcHmac { .. } => return Err("an organization key is not RSA-encrypted".into()),
    }
    .map(Zeroizing::new)
    .map_err(|_| "an organization key could not be decrypted".to_string())?;
    SymKey::from_bytes(&bytes)
}

// ---------------------------------------------------------------------------
// EncString

/// A parsed EncString of a type Reach accepts.
pub enum EncString {
    /// Type 2.
    AesCbcHmac { iv: Zeroizing<Vec<u8>>, data: Zeroizing<Vec<u8>>, mac: Zeroizing<Vec<u8>> },
    /// Type 3.
    RsaOaepSha256(Zeroizing<Vec<u8>>),
    /// Type 4.
    RsaOaepSha1(Zeroizing<Vec<u8>>),
}

impl std::fmt::Debug for EncString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EncString(<redacted>)")
    }
}

impl EncString {
    pub fn parse(s: &str) -> Result<Self, String> {
        if s.len() > MAX_ENC_STRING_CHARS {
            return Err("an encrypted value is too long".into());
        }
        let (kind, rest) = s.split_once('.').ok_or("an encrypted value has no type")?;
        let parts: Vec<&str> = rest.split('|').collect();
        match (kind, parts.as_slice()) {
            ("2", [iv, data, mac]) => {
                let (iv, data, mac) = (b64(iv)?, b64(data)?, b64(mac)?);
                if iv.len() != 16 || mac.len() != 32 || data.is_empty() || data.len() % 16 != 0 {
                    return Err("an encrypted value of type 2 has parts of the wrong length".into());
                }
                Ok(EncString::AesCbcHmac { iv, data, mac })
            }
            ("3", [data]) => Ok(EncString::RsaOaepSha256(b64(data)?)),
            ("4", [data]) => Ok(EncString::RsaOaepSha1(b64(data)?)),
            ("0", _) => Err("an encrypted value of type 0 (no integrity check) is not accepted".into()),
            (other, _) => Err(format!("an encrypted value of type {} is not supported", super::sanitize_display(other, 8))),
        }
    }
}

// ---------------------------------------------------------------------------
// The master key

/// How the master key is derived from the master password, as the server
/// says. Checked against the limits the Bitwarden clients use, so a server
/// cannot make Reach spend minutes or gigabytes on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kdf {
    Pbkdf2 { iterations: u32 },
    Argon2id { iterations: u32, memory_mib: u32, parallelism: u32 },
}

pub const PBKDF2_MIN_ITERATIONS: u32 = 5_000;
pub const PBKDF2_MAX_ITERATIONS: u32 = 2_000_000;
pub const ARGON2_MIN_ITERATIONS: u32 = 2;
pub const ARGON2_MAX_ITERATIONS: u32 = 10;
pub const ARGON2_MIN_MEMORY_MIB: u32 = 15;
pub const ARGON2_MAX_MEMORY_MIB: u32 = 1024;
pub const ARGON2_MAX_PARALLELISM: u32 = 16;

impl Kdf {
    /// The KDF from the server's numbers: type 0 is PBKDF2-SHA256, type 1 is
    /// Argon2id (memory in MiB).
    pub fn from_server(kind: u8, iterations: u32, memory_mib: Option<u32>, parallelism: Option<u32>) -> Result<Self, String> {
        match kind {
            0 => {
                if !(PBKDF2_MIN_ITERATIONS..=PBKDF2_MAX_ITERATIONS).contains(&iterations) {
                    return Err(format!("the server asks for {iterations} PBKDF2 iterations, outside what Reach allows"));
                }
                Ok(Kdf::Pbkdf2 { iterations })
            }
            1 => {
                let memory_mib = memory_mib.ok_or("the server gives no Argon2 memory size")?;
                let parallelism = parallelism.ok_or("the server gives no Argon2 parallelism")?;
                let ok = (ARGON2_MIN_ITERATIONS..=ARGON2_MAX_ITERATIONS).contains(&iterations)
                    && (ARGON2_MIN_MEMORY_MIB..=ARGON2_MAX_MEMORY_MIB).contains(&memory_mib)
                    && (1..=ARGON2_MAX_PARALLELISM).contains(&parallelism);
                if !ok {
                    return Err("the server asks for Argon2 settings outside what Reach allows".into());
                }
                Ok(Kdf::Argon2id { iterations, memory_mib, parallelism })
            }
            other => Err(format!("the server asks for an unknown key derivation ({other})")),
        }
    }

    /// The master key. `salt` is the account's salt as the server gives it
    /// (the email address); it is trimmed and lower-cased here. Slow on
    /// purpose: call it off the async runtime.
    pub fn master_key(&self, password: &str, salt: &str) -> Result<Zeroizing<[u8; 32]>, String> {
        let salt = salt.trim().to_lowercase();
        let mut key = Zeroizing::new([0u8; 32]);
        match *self {
            Kdf::Pbkdf2 { iterations } => {
                pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), iterations, &mut key[..]);
            }
            Kdf::Argon2id { iterations, memory_mib, parallelism } => {
                // Bitwarden hashes the salt first, so it is always 32 bytes.
                let mut salt_hash: [u8; 32] = Sha256::digest(salt.as_bytes()).into();
                let params = argon2::Params::new(memory_mib * 1024, iterations, parallelism, Some(32))
                    .map_err(|e| format!("the Argon2 settings are not valid: {e}"))?;
                let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
                let result = argon.hash_password_into(password.as_bytes(), &salt_hash, &mut key[..]);
                salt_hash.zeroize();
                result.map_err(|e| format!("the master key could not be derived: {e}"))?;
            }
        }
        Ok(key)
    }
}

#[cfg(test)]
#[path = "bitwarden_crypto_tests.rs"]
mod tests;
