//! What Settings → Password managers stores, and how.
//!
//! The non-secret part is one JSON value in the `__settings__` vault under
//! [`CONFIG_KEY`]. Each secret (the Passbolt private key, its passphrase, a
//! TOTP seed, each Bitwarden provider's API key client_secret and master
//! password) is
//! a separate entry in the same vault, encrypted like every
//! other setting, so the configuration can be read and shown without
//! touching them. No IPC command returns a secret: the view says only
//! whether one is stored (`has_private_key` and so on), and saving takes a
//! new value or leaves the stored one alone.
//!
//! The passphrase need not be stored at all ([`PassphraseMode::Ask`], the
//! default for a new setup): Reach then asks for it when a login needs it and
//! keeps it, encrypted, in memory only (see `super::unlock`). Switching from
//! stored to asked removes the stored passphrase, so the two never coexist.
//! Only the switch does, judged against the configuration stored at the
//! moment of the save (or an explicit `clear_passphrase`): a save that was
//! already asking leaves the vault's passphrase entry alone, so a form
//! filled from defaults cannot delete it by accident.
//!
//! One setting is not in the vault: the path of each CLI binary. The
//! `__settings__` vault syncs to every device of the account (and a shared
//! vault's members could reach it), and that binary is handed the private
//! key and passphrase, so a path checked on one computer must not become
//! the program another computer runs. It is kept per device, in
//! [`device_settings_path`]; a `cli_path` still found in the vault's JSON (from
//! an earlier build) is ignored and dropped at the next save.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::ipc::settings_commands::{delete_setting_by_key, read_setting_by_key, write_setting_by_key};
use crate::state::AppState;

/// The settings-vault key of the JSON configuration.
pub const CONFIG_KEY: &str = "password_managers";
/// The settings-vault keys of the Passbolt secrets.
pub const PASSBOLT_PRIVATE_KEY: &str = "pwmanager.passbolt.private_key";
pub const PASSBOLT_PASSPHRASE: &str = "pwmanager.passbolt.passphrase";
pub const PASSBOLT_TOTP_SECRET: &str = "pwmanager.passbolt.totp_secret";
/// The settings-vault keys of the Bitwarden CLI secrets.
pub const BITWARDEN_CLI_CLIENT_SECRET: &str = "pwmanager.bitwarden_cli.client_secret";
pub const BITWARDEN_CLI_MASTER_PASSWORD: &str = "pwmanager.bitwarden_cli.master_password";
/// The settings-vault keys of the built-in Bitwarden client's secrets.
pub const BITWARDEN_CLIENT_SECRET: &str = "pwmanager.bitwarden.client_secret";
pub const BITWARDEN_MASTER_PASSWORD: &str = "pwmanager.bitwarden.master_password";

/// Settings keys only this module may read or write. The generic settings
/// commands refuse them, so a secret cannot be read back through those.
pub fn is_reserved_setting_key(key: &str) -> bool {
    key == CONFIG_KEY || key.starts_with("pwmanager.")
}

/// The largest private key Reach takes, pasted or from a file. Armored
/// OpenPGP keys are a few kilobytes (RSA-4096: about 7 KB). The key goes to
/// the CLI in one environment variable, and Windows allows at most 32,767
/// characters in one, so the cap stays below that.
pub const MAX_PRIVATE_KEY_BYTES: u64 = 32_000;
const _: () = assert!(MAX_PRIVATE_KEY_BYTES < 32_767, "must fit in one Windows environment variable");
const PGP_PRIVATE_BEGIN: &str = "-----BEGIN PGP PRIVATE KEY BLOCK-----";
const PGP_PRIVATE_END: &str = "-----END PGP PRIVATE KEY BLOCK-----";
/// The longest passphrase Reach takes, in UTF-8 bytes, stored or typed when
/// asked. A passphrase that is asked for is held in a fixed-size shielded
/// buffer (see `super::unlock`), so it has to fit in one; a kilobyte is far
/// more than any passphrase that is typed.
pub const MAX_PASSPHRASE_BYTES: usize = 1024;
const MAX_SERVER_ADDRESS_CHARS: usize = 2048;
const MAX_CLI_PATH_CHARS: usize = 4096;
/// The longest API key client_secret Reach takes. Bitwarden's are 30
/// characters.
const MAX_CLIENT_SECRET_CHARS: usize = 256;

pub const DEFAULT_TIMEOUT_SECS: u32 = 60;
pub const MIN_TIMEOUT_SECS: u32 = 10;
pub const MAX_TIMEOUT_SECS: u32 = 300;

/// How long a passphrase that was asked for is kept in memory, by default:
/// fifteen minutes.
pub const DEFAULT_REMEMBER_SECS: u32 = 900;
/// The longest Reach keeps an asked passphrase: eight hours. Settings offers
/// up to four; a hand-edited value is cut to this.
pub const MAX_REMEMBER_SECS: u32 = 8 * 3600;

/// Where the Passbolt server address, key and passphrase come from.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum CredentialsMode {
    /// Stored by Reach in its vault, handed to the CLI for each call. The
    /// user's own CLI configuration file is not read.
    #[default]
    Reach,
    /// The user's existing go-passbolt-cli configuration file, as the CLI
    /// would use it on its own.
    CliConfig,
}

/// How a Passbolt login answers a multi-factor challenge.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum MfaMode {
    /// No MFA on this account; a challenge fails the login.
    #[default]
    None,
    /// Codes generated from a stored TOTP seed.
    TotpSecret,
}

/// Where the passphrase that unlocks the Passbolt private key comes from,
/// with credentials stored by Reach.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum PassphraseMode {
    /// Asked for when a call needs it, and kept in memory (encrypted) for
    /// [`PassboltConfig::passphrase_remember_secs`] at most, or not at all.
    /// Never written anywhere. The default for a new setup.
    #[default]
    Ask,
    /// Stored in Reach's vault with the private key, and handed to the CLI
    /// for every call without asking.
    Stored,
}

/// The Passbolt settings that are not secret.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PassboltConfig {
    /// The `passbolt` binary. Empty: found on PATH. Never read from or
    /// written to the vault (see the module comment): [`load`] fills it in
    /// from this device's own settings file.
    #[serde(skip)]
    pub cli_path: Option<String>,
    pub credentials: CredentialsMode,
    pub server_address: String,
    pub mfa_mode: MfaMode,
    pub timeout_secs: u32,
    /// Asked for or stored. `None` only in a configuration saved before this
    /// setting existed: [`load`] decides it from whether a passphrase is
    /// stored (see [`PassboltConfig::settle_passphrase_mode`]). The field's
    /// own default (`None`), not the struct's, is what a missing key reads
    /// as, so the two cases can be told apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase_mode: Option<PassphraseMode>,
    /// How long an asked passphrase is kept in memory, in seconds. 0: not
    /// kept, asked again by the next connect (one connect that needs it
    /// several times, for jump hosts say, asks once).
    pub passphrase_remember_secs: u32,
}

impl Default for PassboltConfig {
    fn default() -> Self {
        Self {
            cli_path: None,
            credentials: CredentialsMode::Reach,
            server_address: String::new(),
            mfa_mode: MfaMode::None,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            passphrase_mode: Some(PassphraseMode::Ask),
            passphrase_remember_secs: DEFAULT_REMEMBER_SECS,
        }
    }
}

impl PassboltConfig {
    /// The timeout, kept inside the range Settings allows even if the stored
    /// value is not.
    pub fn timeout_secs(&self) -> u32 {
        clamp_timeout(self.timeout_secs)
    }

    /// Asked for or stored; asked for if not yet decided.
    pub fn passphrase_mode(&self) -> PassphraseMode {
        self.passphrase_mode.unwrap_or_default()
    }

    /// How long an asked passphrase is kept, within what Reach allows.
    pub fn remember_secs(&self) -> u32 {
        clamp_remember(self.passphrase_remember_secs)
    }

    /// Whether a login needs the user to type the passphrase: credentials
    /// stored by Reach, and the passphrase not among them. With the CLI's
    /// own configuration the passphrase is the CLI's business.
    pub fn asks_passphrase(&self) -> bool {
        self.credentials == CredentialsMode::Reach && self.passphrase_mode() == PassphraseMode::Ask
    }

    /// Decide the passphrase mode of a configuration saved before there was
    /// one: whoever stored a passphrase keeps using it, everyone else is
    /// asked. A mode already set is left alone.
    pub fn settle_passphrase_mode(&mut self, has_stored_passphrase: bool) {
        if self.passphrase_mode.is_none() {
            self.passphrase_mode =
                Some(if has_stored_passphrase { PassphraseMode::Stored } else { PassphraseMode::Ask });
        }
    }
}

/// The Bitwarden settings that are not secret. The `bw` CLI provider and
/// the built-in client each have one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct BitwardenConfig {
    /// The `bw` binary. Empty: found on PATH. Kept on this device only, like
    /// the Passbolt CLI path. Always empty for the built-in client.
    #[serde(skip)]
    pub cli_path: Option<String>,
    /// The Bitwarden or Vaultwarden server, e.g. `https://vault.bitwarden.com`.
    pub server_url: String,
    /// The personal API key's client_id (`user.<uuid>`). Not secret: it only
    /// names the account. The client_secret is a vault secret.
    pub client_id: String,
    pub timeout_secs: u32,
    /// Asked for (the default) or stored.
    pub password_mode: PassphraseMode,
    /// How long an asked master password is kept in memory, in seconds.
    pub password_remember_secs: u32,
}

impl Default for BitwardenConfig {
    fn default() -> Self {
        Self {
            cli_path: None,
            server_url: String::new(),
            client_id: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            password_mode: PassphraseMode::Ask,
            password_remember_secs: DEFAULT_REMEMBER_SECS,
        }
    }
}

impl BitwardenConfig {
    /// The timeout of one `bw` run, inside the range Settings allows.
    pub fn timeout_secs(&self) -> u32 {
        clamp_timeout(self.timeout_secs)
    }

    /// How long an asked master password is kept, within what Reach allows.
    pub fn remember_secs(&self) -> u32 {
        clamp_remember(self.password_remember_secs)
    }

    /// Whether a login needs the user to type the master password.
    pub fn asks_password(&self) -> bool {
        self.password_mode == PassphraseMode::Ask
    }
}

/// Everything Settings → Password managers stores, minus the secrets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PasswordManagersConfig {
    pub enabled: bool,
    pub passbolt: PassboltConfig,
    pub bitwarden_cli: BitwardenConfig,
    pub bitwarden: BitwardenConfig,
}

/// The Passbolt secrets, read from the vault for one call and wiped when
/// dropped. Its `Debug` says only which are present.
#[derive(Clone, Default)]
pub struct PassboltSecrets {
    pub private_key: Option<Zeroizing<String>>,
    pub passphrase: Option<Zeroizing<String>>,
    pub totp_secret: Option<Zeroizing<String>>,
}

impl fmt::Debug for PassboltSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PassboltSecrets")
            .field("has_private_key", &self.private_key.is_some())
            .field("has_passphrase", &self.passphrase.is_some())
            .field("has_totp_secret", &self.totp_secret.is_some())
            .finish()
    }
}

/// The secrets of one Bitwarden provider, read from the vault for one call
/// and wiped when dropped. Its `Debug` says only which are present.
#[derive(Clone, Default)]
pub struct BitwardenSecrets {
    pub client_secret: Option<Zeroizing<String>>,
    pub master_password: Option<Zeroizing<String>>,
}

impl fmt::Debug for BitwardenSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitwardenSecrets")
            .field("has_client_secret", &self.client_secret.is_some())
            .field("has_master_password", &self.master_password.is_some())
            .finish()
    }
}

/// The configuration and secrets, as read for one call.
#[derive(Clone, Default, Debug)]
pub struct Loaded {
    pub config: PasswordManagersConfig,
    pub passbolt_secrets: PassboltSecrets,
    pub bitwarden_cli_secrets: BitwardenSecrets,
    pub bitwarden_secrets: BitwardenSecrets,
}

/// What `pwmanager_get_config` and `pwmanager_save_config` return. No
/// secrets, only whether each is stored.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PasswordManagersView {
    pub enabled: bool,
    pub passbolt: PassboltView,
    pub bitwarden_cli: BitwardenView,
    pub bitwarden: BitwardenView,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BitwardenView {
    pub cli_path: Option<String>,
    pub server_url: String,
    pub client_id: String,
    pub timeout_secs: u32,
    pub has_client_secret: bool,
    pub has_master_password: bool,
    pub password_mode: PassphraseMode,
    pub password_remember_secs: u32,
    /// An asked master password is in memory now for this account. Filled
    /// in by the commands; `false` from `From<&Loaded>` alone.
    pub password_cached: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PassboltView {
    pub cli_path: Option<String>,
    pub credentials: CredentialsMode,
    pub server_address: String,
    pub mfa_mode: MfaMode,
    pub timeout_secs: u32,
    pub has_private_key: bool,
    pub has_passphrase: bool,
    pub has_totp_secret: bool,
    pub passphrase_mode: PassphraseMode,
    pub passphrase_remember_secs: u32,
    /// An asked passphrase is in memory now for this account ("Forget now"
    /// has something to forget). Filled in by the commands from the
    /// in-memory cache; `false` from `From<&Loaded>` alone.
    pub passphrase_cached: bool,
}

impl From<&Loaded> for PasswordManagersView {
    fn from(l: &Loaded) -> Self {
        let p = &l.config.passbolt;
        Self {
            enabled: l.config.enabled,
            passbolt: PassboltView {
                cli_path: p.cli_path.clone(),
                credentials: p.credentials,
                server_address: p.server_address.clone(),
                mfa_mode: p.mfa_mode,
                timeout_secs: p.timeout_secs(),
                has_private_key: l.passbolt_secrets.private_key.is_some(),
                has_passphrase: l.passbolt_secrets.passphrase.is_some(),
                has_totp_secret: l.passbolt_secrets.totp_secret.is_some(),
                passphrase_mode: p.passphrase_mode(),
                passphrase_remember_secs: p.remember_secs(),
                passphrase_cached: false,
            },
            bitwarden_cli: BitwardenView::new(&l.config.bitwarden_cli, &l.bitwarden_cli_secrets),
            bitwarden: BitwardenView::new(&l.config.bitwarden, &l.bitwarden_secrets),
        }
    }
}

impl BitwardenView {
    fn new(b: &BitwardenConfig, secrets: &BitwardenSecrets) -> Self {
        Self {
            cli_path: b.cli_path.clone(),
            server_url: b.server_url.clone(),
            client_id: b.client_id.clone(),
            timeout_secs: b.timeout_secs(),
            has_client_secret: secrets.client_secret.is_some(),
            has_master_password: secrets.master_password.is_some(),
            password_mode: b.password_mode,
            password_remember_secs: b.remember_secs(),
            password_cached: false,
        }
    }
}

/// What Settings sends to save. A secret left out (or empty) keeps the
/// stored one; `clear_*` removes it. No `Debug`, and wiped when dropped.
#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct PasswordManagersConfigInput {
    #[zeroize(skip)]
    pub enabled: bool,
    pub passbolt: PassboltConfigInput,
    /// Settings always sends both. One left out is saved as the defaults
    /// (its stored secrets are kept).
    #[serde(default)]
    pub bitwarden_cli: BitwardenConfigInput,
    #[serde(default)]
    pub bitwarden: BitwardenConfigInput,
}

#[derive(Deserialize, Default, Zeroize, ZeroizeOnDrop)]
pub struct BitwardenConfigInput {
    #[serde(default)]
    pub cli_path: Option<String>,
    #[serde(default)]
    pub server_url: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
    /// Asked for or stored. Asked for removes a stored master password.
    #[serde(default)]
    #[zeroize(skip)]
    pub password_mode: PassphraseMode,
    #[serde(default)]
    pub password_remember_secs: Option<u32>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub master_password: Option<String>,
    #[serde(default)]
    pub clear_client_secret: bool,
    #[serde(default)]
    pub clear_master_password: bool,
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct PassboltConfigInput {
    #[serde(default)]
    pub cli_path: Option<String>,
    #[serde(default)]
    #[zeroize(skip)]
    pub credentials: CredentialsMode,
    #[serde(default)]
    pub server_address: String,
    #[serde(default)]
    #[zeroize(skip)]
    pub mfa_mode: MfaMode,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
    /// Asked for or stored. Asked for means a stored passphrase is removed
    /// by this save: never both. Left out, it is decided as for a
    /// configuration saved before the setting existed: stored if a
    /// passphrase is stored after this save, asked for otherwise.
    #[serde(default)]
    #[zeroize(skip)]
    pub passphrase_mode: Option<PassphraseMode>,
    #[serde(default)]
    pub passphrase_remember_secs: Option<u32>,
    #[serde(default)]
    pub private_key: Option<String>,
    #[serde(default)]
    pub private_key_file: Option<String>,
    #[serde(default)]
    pub passphrase: Option<String>,
    #[serde(default)]
    pub totp_secret: Option<String>,
    #[serde(default)]
    pub clear_private_key: bool,
    #[serde(default)]
    pub clear_passphrase: bool,
    #[serde(default)]
    pub clear_totp_secret: bool,
}

/// A change to one stored secret.
pub enum SecretChange {
    Keep,
    Clear,
    Set(Zeroizing<String>),
    /// The passphrase only, when the save asks for it: cleared if the
    /// stored configuration had it stored (the user switched to asking),
    /// kept otherwise. Settled by [`passphrase_effect`] when saving, against
    /// what is stored then.
    ClearIfWasStored,
}

impl fmt::Debug for SecretChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SecretChange::Keep => "Keep",
            SecretChange::Clear => "Clear",
            SecretChange::Set(_) => "Set(<redacted>)",
            SecretChange::ClearIfWasStored => "ClearIfWasStored",
        })
    }
}

/// What a save does to the stored passphrase, given the passphrase mode of
/// the configuration stored before it: [`SecretChange::ClearIfWasStored`]
/// clears it only when leaving the stored mode.
pub fn passphrase_effect(change: &SecretChange, stored_mode: PassphraseMode) -> &SecretChange {
    match change {
        SecretChange::ClearIfWasStored if stored_mode == PassphraseMode::Stored => &SecretChange::Clear,
        SecretChange::ClearIfWasStored => &SecretChange::Keep,
        other => other,
    }
}

/// A checked save: the configuration to store and what to do with each
/// secret. Built before anything is written, so a bad value changes nothing.
#[derive(Debug)]
pub struct ValidatedSave {
    pub config: PasswordManagersConfig,
    pub private_key: SecretChange,
    pub passphrase: SecretChange,
    pub totp_secret: SecretChange,
    pub bitwarden_cli: BitwardenSave,
    pub bitwarden: BitwardenSave,
}

/// What a save does to one Bitwarden provider's secrets.
#[derive(Debug)]
pub struct BitwardenSave {
    pub client_secret: SecretChange,
    pub master_password: SecretChange,
}

pub fn clamp_timeout(secs: u32) -> u32 {
    secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS)
}

pub fn clamp_remember(secs: u32) -> u32 {
    secs.min(MAX_REMEMBER_SECS)
}

/// The Passbolt server address: `https://` and a host, nothing that could be
/// read as credentials or a second option. Empty is allowed (not set up yet).
/// Returned as the URL parser normalises it (lower-case host, no default
/// port, IDN as punycode), without a trailing slash, so the stored address
/// is exactly the one that was checked.
pub fn validate_server_address(raw: &str) -> Result<String, String> {
    validate_https_url(raw, "https://passbolt.example.com")
}

/// A server URL as [`validate_server_address`] checks it. `example` is shown
/// in the error for a value that is not a URL.
pub fn validate_https_url(raw: &str, example: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    if s.chars().count() > MAX_SERVER_ADDRESS_CHARS {
        return Err("The server address is too long".into());
    }
    if s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The server address cannot contain spaces or control characters".into());
    }
    let url = reqwest::Url::parse(s).map_err(|_| format!("The server address is not a valid URL (e.g. {example})"))?;
    if url.scheme() != "https" {
        return Err("The server address must start with https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The server address cannot contain a user name or password".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("The server address has no host name".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("The server address cannot have a query (?…) or a fragment (#…)".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// An armored OpenPGP private key, as Passbolt's recovery kit holds it.
pub fn validate_private_key(key: &str) -> Result<(), String> {
    if key.len() as u64 > MAX_PRIVATE_KEY_BYTES {
        return Err("The private key is too large to be an OpenPGP key".into());
    }
    if key.contains('\0') {
        return Err("The private key contains a NUL character".into());
    }
    let begin = key.find(PGP_PRIVATE_BEGIN);
    let end = key.find(PGP_PRIVATE_END);
    match (begin, end) {
        (Some(b), Some(e)) if b < e => Ok(()),
        _ => Err(format!(
            "That is not an armored OpenPGP private key: it must contain \"{PGP_PRIVATE_BEGIN}\" (Passbolt's recovery kit, passbolt-recovery-kit.txt)"
        )),
    }
}

/// Read a private key file, checked the same way as a pasted key.
///
/// The path comes from the webview, so: a network path (`\\server\…`) is
/// refused before it is touched (opening it would send the user's NTLM hash
/// to that server); the file is opened once and everything else is asked of
/// that handle, so it cannot be swapped between the checks and the read; it
/// must be a regular file (not a pipe or a device); and no more than the cap
/// is read, whatever its size claims.
pub fn read_private_key_file(path: &str) -> Result<Zeroizing<String>, String> {
    let trimmed = path.trim();
    if super::cli::is_network_path(trimmed) {
        return Err("The private key file must be on this computer, not on a network share".into());
    }
    let p = Path::new(trimmed);
    if !p.is_absolute() {
        return Err("The private key file must be given with its full path".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        // A FIFO would block the open until someone writes to it.
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(p).map_err(|e| format!("Could not read the private key file: {}", e.kind()))?;
    let meta = file.metadata().map_err(|e| format!("Could not read the private key file: {}", e.kind()))?;
    if !meta.is_file() {
        return Err("The private key path is not a file".into());
    }
    if meta.len() > MAX_PRIVATE_KEY_BYTES {
        return Err("The private key file is too large to be an OpenPGP key".into());
    }
    // Room for one byte past the cap, so a file that grew is noticed without
    // the buffer ever being reallocated (which would leave an unwiped copy).
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_PRIVATE_KEY_BYTES as usize + 1));
    file.take(MAX_PRIVATE_KEY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the private key file: {}", e.kind()))?;
    if bytes.len() as u64 > MAX_PRIVATE_KEY_BYTES {
        return Err("The private key file is too large to be an OpenPGP key".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "The private key file is not text (an armored key is expected)".to_string())?;
    validate_private_key(text)?;
    Ok(Zeroizing::new(text.to_string()))
}

/// A TOTP seed: base32, as Passbolt shows it when MFA is set up. Spaces are
/// dropped and letters upper-cased.
pub fn normalize_totp_secret(raw: &str) -> Result<Zeroizing<String>, String> {
    let s: Zeroizing<String> = Zeroizing::new(
        raw.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_uppercase()).collect(),
    );
    let body = s.trim_end_matches('=');
    if body.len() < 16 || s.len() > 256 {
        return Err("The TOTP secret should be the base32 seed shown when MFA was set up (at least 16 characters)".into());
    }
    if !body.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c)) {
        return Err("The TOTP secret must be base32 (letters A–Z and digits 2–7)".into());
    }
    Ok(s)
}

fn validate_passphrase(p: &str) -> Result<(), String> {
    if p.contains('\0') {
        return Err("The passphrase contains a NUL character".into());
    }
    if p.len() > MAX_PASSPHRASE_BYTES {
        return Err("The passphrase is too long".into());
    }
    Ok(())
}

/// The CLI path: empty means "find it on PATH"; otherwise an absolute path
/// on this computer to a file named `passbolt` or `passbolt.exe`.
///
/// `check_file` also looks at the file itself (it exists; on Unix, who owns
/// it). Saving skips that when the feature is off or the path did not change,
/// so a CLI that was uninstalled does not stop the user from switching the
/// feature off; every run checks the file again anyway.
pub fn validate_cli_path(raw: Option<&str>, check_file: bool) -> Result<Option<String>, String> {
    validate_cli_path_for(&super::passbolt::SPEC, raw, check_file)
}

/// [`validate_cli_path`] for the CLI that `spec` describes.
pub fn validate_cli_path_for(
    spec: &super::cli::CliSpec,
    raw: Option<&str>,
    check_file: bool,
) -> Result<Option<String>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.chars().count() > MAX_CLI_PATH_CHARS || s.chars().any(char::is_control) {
        return Err("The CLI path is not valid".into());
    }
    let p = Path::new(s);
    if !super::cli::is_network_path(s) && !p.is_absolute() {
        return Err(format!("The CLI path must be absolute (or leave it empty to find {} on PATH)", spec.program));
    }
    let prefix = format!("{}: ", spec.provider);
    let strip = |e: String| e.strip_prefix(prefix.as_str()).map(str::to_string).unwrap_or(e);
    super::cli::check_path_shape(spec, p).map_err(strip)?;
    if check_file {
        super::cli::check_file(spec, p).map_err(strip)?;
    }
    Ok(Some(s.to_string()))
}

/// A Bitwarden personal API key client_id: `user.` and a UUID. An
/// organization key (`organization.…`) cannot read the vault. Empty is
/// allowed (not set up yet).
pub fn validate_client_id(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let uuid = s
        .strip_prefix("user.")
        .ok_or_else(|| "The client_id must be your personal API key's, which starts with \"user.\"".to_string())?;
    let parsed = uuid::Uuid::parse_str(uuid)
        .ok()
        .filter(|_| uuid.len() == 36)
        .ok_or_else(|| "The client_id is not valid: \"user.\" and a UUID are expected".to_string())?;
    Ok(format!("user.{}", parsed.hyphenated()))
}

/// A Bitwarden API key client_secret: letters and digits only.
fn validate_client_secret(raw: &str) -> Result<Zeroizing<String>, String> {
    let s = Zeroizing::new(raw.trim().to_string());
    if s.chars().count() > MAX_CLIENT_SECRET_CHARS {
        return Err("The client_secret is too long".into());
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("The client_secret can contain only letters and digits".into());
    }
    Ok(s)
}

/// Check everything Settings sent, reading the key file if one was named.
/// Nothing is stored here. `current_cli_path` is the path this device has
/// stored now: an unchanged path is not looked at again.
pub fn validate_input(
    input: &mut PasswordManagersConfigInput,
    current_cli_path: Option<&str>,
) -> Result<ValidatedSave, String> {
    let current = DeviceSettings { passbolt_cli_path: current_cli_path.map(str::to_string), ..Default::default() };
    validate_input_with(input, &current)
}

/// [`validate_input`], with every CLI path this device has stored now.
pub fn validate_input_with(
    input: &mut PasswordManagersConfigInput,
    current: &DeviceSettings,
) -> Result<ValidatedSave, String> {
    let changed = |new: Option<&str>, old: Option<&str>| {
        new.map(str::trim).filter(|s| !s.is_empty()) != old.map(str::trim).filter(|s| !s.is_empty())
    };
    let check_bw_file = input.enabled && changed(input.bitwarden_cli.cli_path.as_deref(), current.bitwarden_cli_path.as_deref());
    let (bitwarden_cli, bitwarden_cli_save) =
        validate_bitwarden(&mut input.bitwarden_cli, Some((&super::bitwarden_cli::SPEC, check_bw_file)))?;
    let (bitwarden, bitwarden_save) = validate_bitwarden(&mut input.bitwarden, None)?;

    let p = &mut input.passbolt;
    let check_cli_file = input.enabled && changed(p.cli_path.as_deref(), current.passbolt_cli_path.as_deref());
    let config = PasswordManagersConfig {
        enabled: input.enabled,
        passbolt: PassboltConfig {
            cli_path: validate_cli_path(p.cli_path.as_deref(), check_cli_file)?,
            credentials: p.credentials,
            server_address: validate_server_address(&p.server_address)?,
            mfa_mode: p.mfa_mode,
            timeout_secs: clamp_timeout(p.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
            passphrase_mode: p.passphrase_mode,
            passphrase_remember_secs: clamp_remember(p.passphrase_remember_secs.unwrap_or(DEFAULT_REMEMBER_SECS)),
        },
        bitwarden_cli,
        bitwarden,
    };

    let private_key = if p.clear_private_key {
        SecretChange::Clear
    } else if let Some(path) = p.private_key_file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        SecretChange::Set(read_private_key_file(path)?)
    } else if let Some(key) = p.private_key.take().map(Zeroizing::new).filter(|k| !k.trim().is_empty()) {
        let key = Zeroizing::new(key.trim().to_string());
        validate_private_key(&key)?;
        SecretChange::Set(key)
    } else {
        SecretChange::Keep
    };

    let passphrase = if p.passphrase_mode == Some(PassphraseMode::Ask) {
        // Asked for: a passphrase sent along anyway is not kept, and the
        // stored one goes if this save switches from stored to asked (or
        // its removal was asked for).
        if let Some(mut sent) = p.passphrase.take() {
            sent.zeroize();
        }
        if p.clear_passphrase {
            SecretChange::Clear
        } else {
            SecretChange::ClearIfWasStored
        }
    } else if p.clear_passphrase {
        SecretChange::Clear
    } else if let Some(pass) = p.passphrase.take().map(Zeroizing::new).filter(|s| !s.is_empty()) {
        validate_passphrase(&pass)?;
        SecretChange::Set(pass)
    } else {
        SecretChange::Keep
    };

    let totp_secret = if p.clear_totp_secret {
        SecretChange::Clear
    } else if let Some(seed) = p.totp_secret.take().map(Zeroizing::new).filter(|s| !s.trim().is_empty()) {
        SecretChange::Set(normalize_totp_secret(&seed)?)
    } else {
        SecretChange::Keep
    };

    Ok(ValidatedSave {
        config,
        private_key,
        passphrase,
        totp_secret,
        bitwarden_cli: bitwarden_cli_save,
        bitwarden: bitwarden_save,
    })
}

/// Check one Bitwarden provider's settings. `cli` is the CLI to check the
/// path against, and whether to look at the file, for the `bw` provider;
/// `None` for the built-in client, which has no CLI path.
fn validate_bitwarden(
    b: &mut BitwardenConfigInput,
    cli: Option<(&super::cli::CliSpec, bool)>,
) -> Result<(BitwardenConfig, BitwardenSave), String> {
    let cli_path = match cli {
        Some((spec, check_file)) => validate_cli_path_for(spec, b.cli_path.as_deref(), check_file)?,
        None => None,
    };
    let config = BitwardenConfig {
        cli_path,
        server_url: validate_https_url(&b.server_url, "https://vault.bitwarden.com").map_err(|e| e.replace("server address", "server URL"))?,
        client_id: validate_client_id(&b.client_id)?,
        timeout_secs: clamp_timeout(b.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
        password_mode: b.password_mode,
        password_remember_secs: clamp_remember(b.password_remember_secs.unwrap_or(DEFAULT_REMEMBER_SECS)),
    };
    let client_secret = if b.clear_client_secret {
        SecretChange::Clear
    } else if let Some(secret) = b.client_secret.take().map(Zeroizing::new).filter(|s| !s.trim().is_empty()) {
        SecretChange::Set(validate_client_secret(&secret)?)
    } else {
        SecretChange::Keep
    };
    let master_password = if b.password_mode == PassphraseMode::Ask {
        // Asked for: a password sent along anyway is not kept, and a stored
        // one goes. The two never coexist.
        if let Some(mut sent) = b.master_password.take() {
            sent.zeroize();
        }
        SecretChange::Clear
    } else if b.clear_master_password {
        SecretChange::Clear
    } else if let Some(pass) = b.master_password.take().map(Zeroizing::new).filter(|s| !s.is_empty()) {
        validate_passphrase(&pass).map_err(|e| e.replace("passphrase", "master password"))?;
        SecretChange::Set(pass)
    } else {
        SecretChange::Keep
    };
    Ok((config, BitwardenSave { client_secret, master_password }))
}

// ---------------------------------------------------------------------------
// This device's own settings: kept out of the synced vault.

/// The settings file that stays on this device: the CLI path. Next to
/// Reach's other local data; never synced and never put in a vault.
pub fn device_settings_path() -> PathBuf {
    crate::app_data_dir().join("pwmanager").join("device.json")
}

/// What [`device_settings_path`] holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DeviceSettings {
    pub passbolt_cli_path: Option<String>,
    pub bitwarden_cli_path: Option<String>,
}

/// The device settings in `path`. Missing or unreadable: none (find the CLI
/// on PATH).
pub fn read_device_settings(path: &Path) -> DeviceSettings {
    match std::fs::read(path) {
        Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|e| {
            tracing::warn!("pwmanager: {} is unreadable, ignoring it: {e}", path.display());
            DeviceSettings::default()
        }),
        Err(_) => DeviceSettings::default(),
    }
}

/// Store the device settings in `path`: written beside it and renamed over
/// it, so a crash leaves the old file or the new one.
pub fn write_device_settings(path: &Path, settings: &DeviceSettings) -> Result<(), String> {
    let dir = path.parent().ok_or("No folder for the device settings")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let json = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not write {}: {e}", path.display())
    })
}

/// The Passbolt CLI path this device has stored, if any.
pub fn device_cli_path() -> Option<String> {
    device_settings().passbolt_cli_path
}

/// Every CLI path this device has stored, empty ones as `None`.
pub fn device_settings() -> DeviceSettings {
    let d = read_device_settings(&device_settings_path());
    let clean = |p: Option<String>| p.filter(|s| !s.trim().is_empty());
    DeviceSettings { passbolt_cli_path: clean(d.passbolt_cli_path), bitwarden_cli_path: clean(d.bitwarden_cli_path) }
}

// ---------------------------------------------------------------------------
// The vault.

/// The configuration and secrets. A locked vault is an error: nothing can be
/// fetched without the key and passphrase it holds.
pub async fn load(state: &AppState) -> Result<Loaded, String> {
    let manager = state.vault_manager.lock().await;
    if manager.is_locked() {
        return Err("The vault is locked. Unlock Reach first.".into());
    }
    let mut config = read_setting_by_key(&manager, CONFIG_KEY)
        .await
        .and_then(|raw| parse_config(&raw))
        .unwrap_or_default();
    let device = device_settings();
    config.passbolt.cli_path = device.passbolt_cli_path;
    config.bitwarden_cli.cli_path = device.bitwarden_cli_path;
    let secret = |v: Option<String>| v.map(Zeroizing::new).filter(|s| !s.is_empty());
    let passbolt_secrets = PassboltSecrets {
        private_key: secret(read_setting_by_key(&manager, PASSBOLT_PRIVATE_KEY).await),
        passphrase: secret(read_setting_by_key(&manager, PASSBOLT_PASSPHRASE).await),
        totp_secret: secret(read_setting_by_key(&manager, PASSBOLT_TOTP_SECRET).await),
    };
    config.passbolt.settle_passphrase_mode(passbolt_secrets.passphrase.is_some());
    let bitwarden_cli_secrets = BitwardenSecrets {
        client_secret: secret(read_setting_by_key(&manager, BITWARDEN_CLI_CLIENT_SECRET).await),
        master_password: secret(read_setting_by_key(&manager, BITWARDEN_CLI_MASTER_PASSWORD).await),
    };
    let bitwarden_secrets = BitwardenSecrets {
        client_secret: secret(read_setting_by_key(&manager, BITWARDEN_CLIENT_SECRET).await),
        master_password: secret(read_setting_by_key(&manager, BITWARDEN_MASTER_PASSWORD).await),
    };
    Ok(Loaded { config, passbolt_secrets, bitwarden_cli_secrets, bitwarden_secrets })
}

/// The stored configuration JSON. Unreadable means "as shipped": off.
pub fn parse_config(raw: &str) -> Option<PasswordManagersConfig> {
    match serde_json::from_str::<PasswordManagersConfig>(raw) {
        Ok(mut c) => {
            c.passbolt.timeout_secs = clamp_timeout(c.passbolt.timeout_secs);
            c.passbolt.passphrase_remember_secs = clamp_remember(c.passbolt.passphrase_remember_secs);
            c.bitwarden_cli.timeout_secs = clamp_timeout(c.bitwarden_cli.timeout_secs);
            c.bitwarden_cli.password_remember_secs = clamp_remember(c.bitwarden_cli.password_remember_secs);
            c.bitwarden.cli_path = None;
            c.bitwarden.timeout_secs = clamp_timeout(c.bitwarden.timeout_secs);
            c.bitwarden.password_remember_secs = clamp_remember(c.bitwarden.password_remember_secs);
            Some(c)
        }
        Err(e) => {
            tracing::warn!("pwmanager: stored configuration unreadable, using defaults: {e}");
            None
        }
    }
}

async fn apply_secret(
    manager: &mut crate::vault::VaultManager,
    key: &str,
    change: &SecretChange,
) -> Result<(), String> {
    match change {
        // Settled by `passphrase_effect` before it gets here; unsettled, it
        // deletes nothing.
        SecretChange::Keep | SecretChange::ClearIfWasStored => Ok(()),
        SecretChange::Clear => delete_setting_by_key(manager, key).await,
        SecretChange::Set(value) => write_setting_by_key(manager, key, value).await,
    }
}

/// The passphrase mode of the configuration stored now, decided as [`load`]
/// does for one saved before the setting existed.
async fn stored_passphrase_mode(manager: &crate::vault::VaultManager) -> PassphraseMode {
    let mut stored = read_setting_by_key(manager, CONFIG_KEY)
        .await
        .and_then(|raw| parse_config(&raw))
        .unwrap_or_default();
    let has_stored = read_setting_by_key(manager, PASSBOLT_PASSPHRASE).await.map(Zeroizing::new).is_some_and(|s| !s.is_empty());
    stored.passbolt.settle_passphrase_mode(has_stored);
    stored.passbolt.passphrase_mode()
}

/// Whether a save can change which Bitwarden account the `bw` data folders
/// are logged in to: then they are removed (see
/// `super::bitwarden_cli::reset_logins`).
pub fn changes_bitwarden_account(stored: &BitwardenConfig, save: &ValidatedSave) -> bool {
    let new = &save.config.bitwarden_cli;
    stored.server_url.trim() != new.server_url.trim()
        || stored.client_id.trim() != new.client_id.trim()
        || !matches!(save.bitwarden_cli.client_secret, SecretChange::Keep)
}

/// Store a checked save. Returns whether the Bitwarden account may have
/// changed ([`changes_bitwarden_account`]).
pub async fn save(state: &AppState, save: &ValidatedSave) -> Result<bool, String> {
    let json = serde_json::to_string(&save.config).map_err(|e| e.to_string())?;
    let mut manager = state.vault_manager.lock().await;
    if manager.is_locked() {
        return Err("The vault is locked. Unlock Reach first.".into());
    }
    // Before the new configuration replaces it.
    let stored_mode = stored_passphrase_mode(&manager).await;
    let stored_bitwarden = read_setting_by_key(&manager, CONFIG_KEY)
        .await
        .and_then(|raw| parse_config(&raw))
        .unwrap_or_default()
        .bitwarden_cli;
    let bitwarden_account_changed = changes_bitwarden_account(&stored_bitwarden, save);
    // The secrets first: if removing one fails, the configuration that says
    // it is gone ("Ask when needed") is not written, so what Settings shows
    // is never less than what is stored.
    apply_secret(&mut manager, PASSBOLT_PRIVATE_KEY, &save.private_key).await?;
    apply_secret(&mut manager, PASSBOLT_PASSPHRASE, passphrase_effect(&save.passphrase, stored_mode)).await?;
    apply_secret(&mut manager, PASSBOLT_TOTP_SECRET, &save.totp_secret).await?;
    for (secrets, client_key, password_key) in [
        (&save.bitwarden_cli, BITWARDEN_CLI_CLIENT_SECRET, BITWARDEN_CLI_MASTER_PASSWORD),
        (&save.bitwarden, BITWARDEN_CLIENT_SECRET, BITWARDEN_MASTER_PASSWORD),
    ] {
        apply_secret(&mut manager, client_key, &secrets.client_secret).await?;
        // "Ask when needed" clears it on every save: delete only what is there.
        let has_master_password = read_setting_by_key(&manager, password_key).await.map(Zeroizing::new).is_some();
        if has_master_password || !matches!(secrets.master_password, SecretChange::Clear) {
            apply_secret(&mut manager, password_key, &secrets.master_password).await?;
        }
    }
    write_setting_by_key(&mut manager, CONFIG_KEY, &json).await?;
    drop(manager);
    let path = device_settings_path();
    let mut device = read_device_settings(&path);
    if device.passbolt_cli_path != save.config.passbolt.cli_path
        || device.bitwarden_cli_path != save.config.bitwarden_cli.cli_path
    {
        device.passbolt_cli_path = save.config.passbolt.cli_path.clone();
        device.bitwarden_cli_path = save.config.bitwarden_cli.cli_path.clone();
        write_device_settings(&path, &device)?;
    }
    tracing::info!(
        "pwmanager: saved configuration enabled={} credentials={:?} mfa={:?} passphrase={:?} remember={}s",
        save.config.enabled,
        save.config.passbolt.credentials,
        save.config.passbolt.mfa_mode,
        save.config.passbolt.passphrase_mode(),
        save.config.passbolt.remember_secs()
    );
    tracing::info!(
        "pwmanager: saved Bitwarden configuration cli_password={:?} password={:?}",
        save.config.bitwarden_cli.password_mode,
        save.config.bitwarden.password_mode,
    );
    Ok(bitwarden_account_changed)
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
