//! Bitwarden and Vaultwarden, through Reach's own client of the Bitwarden
//! server API: no CLI, no Node, no data folder.
//!
//! Vaultwarden implements the same API, so one client works with both. Only
//! the server URL is different.
//!
//! One call is two or three HTTPS requests:
//!
//! 1. `POST <identity>/connect/token` with the personal API key
//!    (`client_credentials`). An API key login needs no second factor. The
//!    answer has an access token and the account's key derivation settings.
//! 2. The picker: `GET <api>/sync`, the encrypted vault. A connect: `GET
//!    <api>/accounts/profile` (the account's keys) and `GET
//!    <api>/ciphers/<id>` (the one item).
//! 3. Nothing more: the vault is opened here, in memory, with the master
//!    password (see [`super::bitwarden_crypto`]). The master password and
//!    the keys made from it never leave this process.
//!
//! The access token, the keys and every decrypted value are kept for this
//! one call and wiped after it. Nothing is written to disk. A password
//! changed in the vault is used at the next connect.
//!
//! Rules:
//!
//! - HTTPS only, with the system's certificate check (see `crate::http`).
//!   No redirects: the access token goes to the configured server or not at
//!   all.
//! - Each response is read up to [`MAX_RESPONSE_BYTES`]. The key derivation
//!   cost the server asks for is checked against limits before it is used.
//! - Only authenticated encryption (AES-CBC with HMAC) is accepted for vault
//!   data. A value whose MAC does not verify is refused.
//! - Entry ids are UUIDs, parsed and formatted again before they go in a URL.
//! - The device id sent with the login is the same for each account on each
//!   server, so the server does not see a new device at each call.

use std::collections::HashMap;
use std::time::Duration;

use serde::de::IgnoredAny;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use super::bitwarden_crypto::{self as crypto, Kdf, SymKey, MAC_MISMATCH};
use super::config::{BitwardenConfig, BitwardenSecrets};
use super::unlock::Passphrase;
use super::{sanitize_display, EntrySummary, Failure, PasswordManager, ProviderId, ProviderStatus};

/// The name in messages and in Settings.
pub(super) const NAME: &str = "Bitwarden";

/// The most Reach reads of one response. A sync of a vault with thousands
/// of items is a few megabytes.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// The client the requests say they come from. Vaultwarden refuses a login
/// without a client version. The API key login is a feature of the CLI, so
/// Reach uses the CLI's client name and device types.
const CLIENT_NAME: &str = "cli";
const CLIENT_VERSION: &str = "2025.1.0";

/// The Bitwarden device type of this platform (the CLI's types).
const fn device_type() -> u8 {
    if cfg!(windows) {
        23
    } else if cfg!(target_os = "macos") {
        24
    } else {
        25
    }
}

/// The Bitwarden item type of a login.
const ITEM_TYPE_LOGIN: u8 = 1;

/// The longest error text from the server that Reach shows.
const MAX_ERROR_CHARS: usize = 300;

/// A Bitwarden item id: a UUID, returned in canonical lower-case form.
pub fn validate_entry_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    let bad = || format!("{NAME}: '{}' is not a Bitwarden item id", sanitize_display(trimmed, 40));
    if trimmed.len() != 36 {
        return Err(bad());
    }
    uuid::Uuid::parse_str(trimmed).map(|u| u.hyphenated().to_string()).map_err(|_| bad())
}

// ---------------------------------------------------------------------------
// Where the requests go

/// The identity and API base URLs of a server, without a trailing slash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub identity: String,
    pub api: String,
}

/// The endpoints of the server at `server_url`. The Bitwarden cloud has its
/// own host for each part; a self-hosted server (Vaultwarden, or Bitwarden)
/// has them under `/identity` and `/api`.
pub fn endpoints(server_url: &str) -> Result<Endpoints, String> {
    let s = server_url.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err(format!("{NAME}: no server URL is set. Set it in Settings → Password managers."));
    }
    let url = reqwest::Url::parse(s).map_err(|_| format!("{NAME}: the server URL is not valid"))?;
    let host = url.host_str().unwrap_or_default();
    let plain_http_ok = cfg!(test) && url.scheme() == "http" && (host == "127.0.0.1" || host == "[::1]");
    if url.scheme() != "https" && !plain_http_ok {
        return Err(format!("{NAME}: the server URL must start with https://"));
    }
    Ok(match host {
        "vault.bitwarden.com" => Endpoints {
            identity: "https://identity.bitwarden.com".into(),
            api: "https://api.bitwarden.com".into(),
        },
        "vault.bitwarden.eu" => Endpoints {
            identity: "https://identity.bitwarden.eu".into(),
            api: "https://api.bitwarden.eu".into(),
        },
        _ => Endpoints { identity: format!("{s}/identity"), api: format!("{s}/api") },
    })
}

/// The device id this account logs in with: a UUID made from a hash of the
/// server and the client_id, so it is the same at each call. Not secret.
pub fn device_id(server_url: &str, client_id: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"reach bitwarden device\0");
    h.update(server_url.trim().as_bytes());
    h.update(b"\0");
    h.update(client_id.trim().as_bytes());
    let mut bytes: [u8; 16] = h.finalize()[..16].try_into().expect("a SHA-256 hash has 32 bytes");
    // Version 4, RFC 4122 variant: the form Bitwarden's own clients use.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).hyphenated().to_string()
}

/// An `application/x-www-form-urlencoded` body, in a buffer that is wiped
/// when dropped (it holds the client_secret).
pub fn form_body(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::new());
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        for (j, part) in [k, v].into_iter().enumerate() {
            if j == 1 {
                out.push('=');
            }
            for b in part.bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
                    _ => {
                        const HEX: &[u8; 16] = b"0123456789ABCDEF";
                        out.push('%');
                        out.push(HEX[usize::from(b >> 4)] as char);
                        out.push(HEX[usize::from(b & 0x0f)] as char);
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// What the server sends

#[derive(Deserialize, Default)]
struct MasterPasswordUnlock {
    #[serde(default)]
    salt: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DecryptionOptions {
    #[serde(default)]
    master_password_unlock: Option<MasterPasswordUnlock>,
}

/// The answer to the API key login. Bitwarden and Vaultwarden write these
/// keys in PascalCase; the aliases also take camelCase.
#[derive(Deserialize)]
pub struct TokenResponse {
    access_token: String,
    #[serde(default, rename = "Kdf", alias = "kdf")]
    kdf: Option<u8>,
    #[serde(default, rename = "KdfIterations", alias = "kdfIterations")]
    kdf_iterations: Option<u32>,
    #[serde(default, rename = "KdfMemory", alias = "kdfMemory")]
    kdf_memory: Option<u32>,
    #[serde(default, rename = "KdfParallelism", alias = "kdfParallelism")]
    kdf_parallelism: Option<u32>,
    #[serde(default, rename = "UserDecryptionOptions", alias = "userDecryptionOptions")]
    decryption: Option<DecryptionOptions>,
}

impl Drop for TokenResponse {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}

impl TokenResponse {
    /// The key derivation the server gave, if it gave one.
    fn kdf(&self) -> Option<Result<Kdf, String>> {
        let kind = self.kdf?;
        let iterations = self.kdf_iterations?;
        Some(Kdf::from_server(kind, iterations, self.kdf_memory, self.kdf_parallelism))
    }

    fn salt(&self) -> Option<&str> {
        self.decryption.as_ref()?.master_password_unlock.as_ref()?.salt.as_deref().filter(|s| !s.trim().is_empty())
    }
}

/// The answer to `POST /accounts/prelogin`: the key derivation of an
/// account, for a server whose login answer does not hold it.
#[derive(Deserialize)]
struct Prelogin {
    #[serde(rename = "kdf", alias = "Kdf")]
    kdf: u8,
    #[serde(rename = "kdfIterations", alias = "KdfIterations")]
    kdf_iterations: u32,
    #[serde(default, rename = "kdfMemory", alias = "KdfMemory")]
    kdf_memory: Option<u32>,
    #[serde(default, rename = "kdfParallelism", alias = "KdfParallelism")]
    kdf_parallelism: Option<u32>,
}

#[derive(Deserialize)]
pub struct Organization {
    id: String,
    #[serde(default)]
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(default)]
    email: String,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    private_key: Option<String>,
    #[serde(default)]
    organizations: Vec<Organization>,
}

#[derive(Deserialize)]
struct Uri {
    #[serde(default)]
    uri: Option<String>,
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    uris: Option<Vec<Uri>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cipher {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<u8>,
    #[serde(default)]
    organization_id: Option<String>,
    #[serde(default)]
    folder_id: Option<String>,
    /// The item's own key, when it has one.
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    login: Option<Login>,
    #[serde(default)]
    deleted_date: Option<IgnoredAny>,
}

impl Cipher {
    /// A login item with a password, not in the trash.
    fn is_usable_login(&self) -> bool {
        self.kind == Some(ITEM_TYPE_LOGIN)
            && self.deleted_date.is_none()
            && self.login.as_ref().is_some_and(|l| l.password.as_deref().is_some_and(|p| !p.is_empty()))
    }
}

#[derive(Deserialize)]
pub struct Sync {
    profile: Profile,
    #[serde(default)]
    ciphers: Vec<Cipher>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default, rename = "message", alias = "Message")]
    message: Option<String>,
}

/// A message for a failed response. `login` says it came from the API key
/// login, where a 400 or 401 means a wrong API key.
pub fn error_message(status: u16, body: &[u8], login: bool) -> String {
    let parsed: Option<ErrorBody> = serde_json::from_slice(body).ok();
    let code = parsed.as_ref().and_then(|b| b.error.as_deref()).unwrap_or_default();
    // Bitwarden sends the OAuth error code. Vaultwarden sends an empty code
    // and "Incorrect client_id" or "Incorrect client_secret" as its message.
    let names_the_key = parsed.as_ref().and_then(|b| b.message.as_deref()).is_some_and(|m| {
        let m = m.to_lowercase();
        m.contains("client_id") || m.contains("client_secret")
    });
    if login && (matches!(code, "invalid_client" | "invalid_grant") || names_the_key || status == 401) {
        return format!("{NAME}: the API key (client_id or client_secret) is wrong. Copy it again from the web vault.");
    }
    match status {
        401 | 403 => return format!("{NAME}: the server refused the access token. Try again."),
        404 => return format!("{NAME}: the server does not know this address. Check the server URL."),
        429 => return format!("{NAME}: the server refused too many requests. Wait a minute and try again."),
        _ => {}
    }
    // Vaultwarden sends an empty error_description next to its message.
    let detail = parsed.as_ref().and_then(|b| {
        [b.error_description.as_deref(), b.message.as_deref()]
            .into_iter()
            .flatten()
            .map(|d| sanitize_display(d.trim(), MAX_ERROR_CHARS))
            .find(|d| !d.is_empty())
    });
    match detail {
        Some(d) => format!("{NAME}: the server answered {status}: {d}"),
        None => format!("{NAME}: the server answered {status}"),
    }
}

/// Whether a failed `GET /ciphers/<id>` means that the item is not there:
/// Bitwarden answers 404, Vaultwarden 400 with "Cipher doesn't exist".
pub fn is_missing_item(status: u16, body: &[u8]) -> bool {
    if status == 404 {
        return true;
    }
    let parsed: Option<ErrorBody> = serde_json::from_slice(body).ok();
    status == 400
        && parsed.and_then(|b| b.message).is_some_and(|m| {
            let m = m.to_lowercase();
            m.contains("doesn't exist") || m.contains("does not exist") || m.contains("not found")
        })
}

/// A failed request: the HTTP status, when there was an answer, and the
/// message to show.
#[derive(Debug)]
struct HttpError {
    status: Option<u16>,
    body: Zeroizing<Vec<u8>>,
    message: String,
}

impl From<HttpError> for String {
    fn from(e: HttpError) -> Self {
        e.message
    }
}

impl From<HttpError> for Failure {
    fn from(e: HttpError) -> Self {
        Failure::Other(e.message)
    }
}

impl HttpError {
    fn new(message: String) -> Self {
        Self { status: None, body: Zeroizing::new(Vec::new()), message }
    }
}

// ---------------------------------------------------------------------------
// Opening the vault

/// The keys of one account, opened with the master password.
pub struct Keys {
    user: SymKey,
    /// The organization keys, by organization id.
    orgs: HashMap<String, SymKey>,
}

impl Keys {
    /// Open the account's keys. `master_key` is the KDF output of the master
    /// password. A MAC that does not verify on the user key means that the
    /// master password is wrong.
    pub fn open(master_key: &[u8; 32], profile: &Profile, need_orgs: bool) -> Result<Self, Failure> {
        let enc_user_key = profile
            .key
            .as_deref()
            .ok_or_else(|| Failure::Other(format!("{NAME}: the server sent no account key")))?;
        let user = match SymKey::stretch(master_key).decrypt_key(enc_user_key) {
            Ok(k) => k,
            Err(e) if e == MAC_MISMATCH => {
                return Err(Failure::WrongPassphrase(format!("{NAME}: the master password is wrong.")));
            }
            Err(e) => return Err(Failure::Other(format!("{NAME}: the account key could not be opened: {e}"))),
        };
        let mut orgs = HashMap::new();
        if need_orgs && !profile.organizations.is_empty() {
            let private_key = profile
                .private_key
                .as_deref()
                .ok_or_else(|| Failure::Other(format!("{NAME}: the server sent no private key")))
                .and_then(|enc| user.decrypt(enc).map_err(|e| Failure::Other(format!("{NAME}: {e}"))))
                .and_then(|der| crypto::rsa_private_key(&der).map_err(|e| Failure::Other(format!("{NAME}: {e}"))))?;
            for org in &profile.organizations {
                let Some(enc) = org.key.as_deref() else { continue };
                match crypto::decrypt_org_key(&private_key, enc) {
                    Ok(k) => {
                        orgs.insert(org.id.to_lowercase(), k);
                    }
                    Err(e) => tracing::warn!("pwmanager: {NAME}: an organization key was not opened: {e}"),
                }
            }
        }
        Ok(Self { user, orgs })
    }

    /// The key the item's fields are encrypted with.
    fn item_key(&self, cipher: &Cipher) -> Result<SymKey, String> {
        let base = match cipher.organization_id.as_deref() {
            Some(org) => self.orgs.get(&org.to_lowercase()).ok_or("the key of the item's organization is not known")?,
            None => &self.user,
        };
        match cipher.key.as_deref() {
            Some(enc) => base.decrypt_key(enc),
            None => Ok(base.clone()),
        }
    }

    fn text(key: &SymKey, enc: Option<&str>, max: usize) -> Result<Option<String>, String> {
        match enc {
            Some(e) if !e.is_empty() => {
                let plain = key.decrypt_string(e)?;
                Ok(Some(sanitize_display(plain.trim(), max)).filter(|s| !s.is_empty()))
            }
            _ => Ok(None),
        }
    }

    /// The picker's line for one item, metadata only.
    pub fn summary(&self, cipher: &Cipher) -> Result<Option<EntrySummary>, String> {
        if !cipher.is_usable_login() {
            return Ok(None);
        }
        let Some(id) = cipher.id.as_deref().and_then(|i| validate_entry_id(i).ok()) else { return Ok(None) };
        let key = self.item_key(cipher)?;
        let login = cipher.login.as_ref().expect("checked in is_usable_login");
        let mut uri = None;
        for u in login.uris.iter().flatten() {
            uri = Self::text(&key, u.uri.as_deref(), 1024)?;
            if uri.is_some() {
                break;
            }
        }
        Ok(Some(EntrySummary {
            id,
            name: Self::text(&key, cipher.name.as_deref(), 256)?.unwrap_or_default(),
            username: Self::text(&key, login.username.as_deref(), 256)?,
            uri,
            folder_id: cipher.folder_id.as_deref().and_then(|f| validate_entry_id(f).ok()),
        }))
    }

    /// The item's password, exactly as stored.
    pub fn password(&self, cipher: &Cipher) -> Result<Zeroizing<String>, String> {
        if !cipher.is_usable_login() {
            return Err("the item is not a login with a password".into());
        }
        let key = self.item_key(cipher)?;
        let enc = cipher.login.as_ref().and_then(|l| l.password.as_deref()).expect("checked in is_usable_login");
        key.decrypt_string(enc)
    }
}

/// The picker's list: every usable login item, sorted by name. An item that
/// does not open is skipped (and counted in the log), so one bad item does
/// not hide the rest.
pub fn list_entries(keys: &Keys, ciphers: &[Cipher]) -> Vec<EntrySummary> {
    let mut skipped = 0usize;
    let mut out: Vec<EntrySummary> = ciphers
        .iter()
        .filter_map(|c| match keys.summary(c) {
            Ok(entry) => entry,
            Err(_) => {
                skipped += 1;
                None
            }
        })
        .collect();
    if skipped > 0 {
        tracing::warn!("pwmanager: {NAME}: {skipped} item(s) could not be opened and are not listed");
    }
    out.sort_by_cached_key(|e| e.name.to_lowercase());
    out
}

// ---------------------------------------------------------------------------
// The provider

pub(crate) struct Bitwarden {
    cfg: BitwardenConfig,
    secrets: BitwardenSecrets,
    enabled: bool,
}

/// One logged-in call: the HTTP client, the endpoints and the access token.
struct Session {
    http: reqwest::Client,
    endpoints: Endpoints,
    token: TokenResponse,
}

impl Bitwarden {
    pub(crate) fn new(cfg: BitwardenConfig, secrets: BitwardenSecrets, enabled: bool) -> Self {
        Self { cfg, secrets, enabled }
    }

    /// Enough is set up to try a login. A master password that is asked for
    /// when needed counts as there.
    fn configured(&self) -> bool {
        !self.cfg.server_url.trim().is_empty()
            && !self.cfg.client_id.trim().is_empty()
            && self.secrets.client_secret.is_some()
            && (self.cfg.asks_password() || self.secrets.master_password.is_some())
    }

    fn client(&self) -> Result<reqwest::Client, String> {
        crate::http::client_builder()
            .timeout(Duration::from_secs(u64::from(self.cfg.timeout_secs())))
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!cfg!(test))
            .user_agent(concat!("Reach/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("{NAME}: the HTTP client could not be made: {e}"))
    }

    fn headers(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header("Bitwarden-Client-Name", CLIENT_NAME)
            .header("Bitwarden-Client-Version", CLIENT_VERSION)
            .header("Device-Type", device_type().to_string())
            .header("Accept", "application/json")
    }

    /// Send `req` and read the body, up to [`MAX_RESPONSE_BYTES`]. A status
    /// other than 2xx is an error with [`error_message`].
    async fn send(req: reqwest::RequestBuilder, login: bool) -> Result<Zeroizing<Vec<u8>>, HttpError> {
        let mut resp = Self::headers(req).send().await.map_err(|e| {
            let what = if e.is_timeout() { "did not answer in time" } else { "could not be reached" };
            HttpError::new(format!(
                "{NAME}: the server {what}: {}",
                sanitize_display(&e.without_url().to_string(), MAX_ERROR_CHARS)
            ))
        })?;
        let status = resp.status();
        let too_large = || HttpError::new(format!("{NAME}: the server's answer is too large"));
        if resp.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
            return Err(too_large());
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| HttpError::new(format!("{NAME}: the server's answer was cut: {}", e.without_url())))?
        {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let message = error_message(status.as_u16(), &body, login);
            return Err(HttpError { status: Some(status.as_u16()), body, message });
        }
        Ok(body)
    }

    fn parse<T: serde::de::DeserializeOwned>(body: &[u8], what: &str) -> Result<T, String> {
        serde_json::from_slice(body).map_err(|_| format!("{NAME}: the server's {what} was not understood"))
    }

    /// Log in with the API key.
    async fn login(&self) -> Result<Session, String> {
        let endpoints = endpoints(&self.cfg.server_url)?;
        let client_id = self.cfg.client_id.trim();
        if client_id.is_empty() {
            return Err(format!("{NAME}: no API key client_id is set. Set it in Settings → Password managers."));
        }
        let secret = self
            .secrets
            .client_secret
            .as_ref()
            .ok_or_else(|| format!("{NAME}: no API key client_secret is stored. Set it in Settings → Password managers."))?;
        let device = device_id(&self.cfg.server_url, client_id);
        let device_type = device_type().to_string();
        let body = form_body(&[
            ("grant_type", "client_credentials"),
            ("scope", "api"),
            ("client_id", client_id),
            ("client_secret", secret.trim()),
            ("deviceType", &device_type),
            ("deviceIdentifier", &device),
            ("deviceName", "Reach"),
        ]);
        let http = self.client()?;
        let req = http
            .post(format!("{}/connect/token", endpoints.identity))
            .header("Content-Type", "application/x-www-form-urlencoded; charset=utf-8")
            .body(body.as_bytes().to_vec());
        let resp = Self::send(req, true).await?;
        let token: TokenResponse = Self::parse(&resp, "login answer")?;
        if token.access_token.is_empty() {
            return Err(format!("{NAME}: the server's login answer has no access token"));
        }
        tracing::debug!("pwmanager: {NAME}: logged in with the API key");
        Ok(Session { http, endpoints, token })
    }

    async fn get(session: &Session, path: &str) -> Result<Zeroizing<Vec<u8>>, HttpError> {
        let req = session.http.get(format!("{}{path}", session.endpoints.api)).bearer_auth(&session.token.access_token);
        Self::send(req, false).await
    }

    /// The key derivation: from the login answer, else from prelogin.
    async fn kdf(session: &Session, email: &str) -> Result<Kdf, String> {
        if let Some(kdf) = session.token.kdf() {
            return kdf.map_err(|e| format!("{NAME}: {e}"));
        }
        let body = serde_json::to_vec(&serde_json::json!({ "email": email })).map_err(|e| e.to_string())?;
        let req = session
            .http
            .post(format!("{}/accounts/prelogin", session.endpoints.identity))
            .header("Content-Type", "application/json")
            .body(body);
        let p: Prelogin = Self::parse(&Self::send(req, false).await?, "key derivation answer")?;
        Kdf::from_server(p.kdf, p.kdf_iterations, p.kdf_memory, p.kdf_parallelism).map_err(|e| format!("{NAME}: {e}"))
    }

    /// Open the account's keys with the master password.
    async fn open(&self, session: &Session, profile: &Profile, typed: Option<&Passphrase>, need_orgs: bool) -> Result<Keys, Failure> {
        let password = match (typed, self.secrets.master_password.as_ref()) {
            (Some(p), _) => p.reveal(),
            (None, Some(stored)) if !self.cfg.asks_password() => stored.clone(),
            _ => return Err(Failure::Other(format!("{NAME}: no master password is stored. Set it in Settings → Password managers."))),
        };
        let salt = session.token.salt().unwrap_or(&profile.email).to_string();
        if salt.trim().is_empty() {
            return Err(Failure::Other(format!("{NAME}: the server sent no account email")));
        }
        let kdf = Self::kdf(session, &salt).await?;
        // The KDF is slow on purpose: run it off the async workers.
        let master_key = tokio::task::spawn_blocking(move || kdf.master_key(&password, &salt))
            .await
            .map_err(|_| Failure::Other(format!("{NAME}: the master key could not be derived")))?
            .map_err(|e| Failure::Other(format!("{NAME}: {e}")))?;
        Keys::open(&master_key, profile, need_orgs)
    }
}

impl PasswordManager for Bitwarden {
    async fn status(&self) -> ProviderStatus {
        let detail = match endpoints(&self.cfg.server_url) {
            Ok(_) => self.server_host().map(|h| format!("Built-in client, server {h}")),
            Err(_) if self.cfg.server_url.trim().is_empty() => Some("Built-in client".into()),
            Err(e) => Some(e),
        };
        ProviderStatus {
            id: ProviderId::Bitwarden.as_str().into(),
            name: NAME.into(),
            enabled: self.enabled,
            // Nothing to install: the client is part of Reach.
            available: true,
            configured: self.configured(),
            version: None,
            detail,
        }
    }

    fn passphrase_prompt(&self) -> Option<u32> {
        self.cfg.asks_password().then(|| self.cfg.remember_secs())
    }

    fn server_host(&self) -> Option<String> {
        let url = reqwest::Url::parse(self.cfg.server_url.trim()).ok()?;
        url.host_str().map(|h| sanitize_display(h, 253)).filter(|h| !h.is_empty())
    }

    async fn list(&self, passphrase: Option<&Passphrase>) -> Result<Vec<EntrySummary>, Failure> {
        let session = self.login().await?;
        let body = Self::get(&session, "/sync?excludeDomains=true").await?;
        let sync: Sync = Self::parse(&body, "vault")?;
        drop(body);
        let need_orgs = sync.ciphers.iter().any(|c| c.organization_id.is_some());
        let keys = self.open(&session, &sync.profile, passphrase, need_orgs).await?;
        Ok(list_entries(&keys, &sync.ciphers))
    }

    async fn resolve(&self, entry_id: &str, passphrase: Option<&Passphrase>) -> Result<Zeroizing<String>, Failure> {
        let id = validate_entry_id(entry_id)?;
        let session = self.login().await?;
        let cipher: Cipher = match Self::get(&session, &format!("/ciphers/{id}")).await {
            Ok(body) => Self::parse(&body, "item")?,
            Err(e) if e.status.is_some_and(|s| is_missing_item(s, &e.body)) => {
                return Err(Failure::Other(format!("{NAME}: entry not found (it may be deleted, or not shared with you)")));
            }
            Err(e) => return Err(e.into()),
        };
        if cipher.id.as_deref().and_then(|i| validate_entry_id(i).ok()).as_deref() != Some(id.as_str()) {
            return Err(Failure::Other(format!("{NAME}: the server sent another item than the one asked for")));
        }
        let profile: Profile = Self::parse(&Self::get(&session, "/accounts/profile").await?, "account profile")?;
        let keys = self.open(&session, &profile, passphrase, cipher.organization_id.is_some()).await?;
        keys.password(&cipher).map_err(|e| Failure::Other(format!("{NAME}: {e}")))
    }
}

#[cfg(test)]
#[path = "bitwarden_tests.rs"]
mod tests;
