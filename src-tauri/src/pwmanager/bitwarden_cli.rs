//! Bitwarden and Vaultwarden, through the official Bitwarden command-line
//! client (the `bw` binary).
//!
//! Vaultwarden implements the Bitwarden server API, so the same provider
//! works with both: only the server URL is different.
//!
//! Unlike go-passbolt-cli, `bw` keeps state on disk: a data file with the
//! login tokens, the device id and the encrypted copy of the vault. Reach
//! gives it a data folder of its own for each account
//! ([`account_dir`]), so the user's own `bw` login is never touched and
//! two accounts never mix. One call is a short sequence of runs, all
//! with the same folder:
//!
//! 1. `bw unlock` with the master password. It prints a session key.
//! 2. If the folder has no login yet (or the login expired): `bw config
//!    server`, `bw login --apikey` with the personal API key, then step 1
//!    again. An API key login needs no second factor and sends no
//!    "new device" email, and the device id stays the same across calls.
//! 3. `bw sync` with the session key, so a password changed in the vault is
//!    used at the next connect.
//! 4. `bw list items` (the picker) or `bw get password <id>` (a connect).
//!
//! The session key is kept in memory for this one call only and wiped after
//! it. The master password goes to `bw unlock` only.
//!
//! How each run is started follows the Passbolt rules (see `super::passbolt`
//! and `super::cli`):
//!
//! - Secrets go in the child's environment, never on its command line and
//!   never in a file. The command is built only when a CLI slot is free,
//!   right before it starts.
//! - The environment starts empty: only `super::cli::INHERITED_ENV` is
//!   copied from Reach's own. `NODE_OPTIONS` (which can load code),
//!   `NODE_TLS_REJECT_UNAUTHORIZED` (which can turn off the TLS check) and
//!   `NODE_EXTRA_CA_CERTS` never get through.
//! - `BW_NOINTERACTION=true` and `--nointeraction`: `bw` never prompts. No
//!   stdin either.
//! - Entry ids are UUIDs, parsed and formatted again before they become an
//!   argument.
//! - The binary must be called `bw` (`bw.exe`), and must pass the same
//!   file checks as the Passbolt CLI. The npm package's `bw.cmd` on Windows
//!   is refused: use the standalone `bw.exe`.
//! - One `bw` sequence at a time ([`SEQUENCE`]), because concurrent runs
//!   would write the same data file.
//!
//! What Reach cannot prevent: `bw list items` prints whole items, the
//! passwords too. Reach reads that output into a buffer that is wiped
//! when dropped, keeps only names, usernames, URLs and folder ids, and
//! never sends the rest anywhere. Reading one password at connect time
//! uses `bw get password`, which prints that password only.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
#[cfg(desktop)]
use std::time::Duration;

use serde::de::IgnoredAny;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::cli::{is_inherited_env, strip_control, truncate_chars, CliSpec};
use super::config::{BitwardenCliConfig, BitwardenCliSecrets};
use super::unlock::Passphrase;
use super::{sanitize_display, EntrySummary, Failure, PasswordManager, ProviderId, ProviderStatus};

pub(super) const NAME: &str = "Bitwarden (CLI)";

/// The file names the CLI binary may have, compared without regard to case.
pub const CLI_FILE_NAMES: &[&str] = &["bw", "bw.exe"];

pub const INSTALL_HINT: &str = "Install the Bitwarden CLI (the `bw` command): the standalone zip from https://bitwarden.com/download/ (Windows: bw.exe, not the npm package), `brew install bitwarden-cli`, or `snap install bw`. Then put it on PATH or set its path here.";

/// The `bw` binary, for the shared CLI checks in `super::cli`.
pub const SPEC: CliSpec = CliSpec { provider: NAME, program: "bw", file_names: CLI_FILE_NAMES, install_hint: INSTALL_HINT };

/// Environment variables that configure `bw` or the Node runtime inside it.
/// None is in the allowlist, and each is also removed by name, in case one
/// is ever added to the allowlist by mistake. Reach sets the `BW_*` and
/// `BITWARDENCLI_APPDATA_DIR` values it needs itself.
pub const BLOCKED_ENV: &[&str] = &[
    "BW_SESSION",
    "BW_CLIENTID",
    "BW_CLIENTSECRET",
    "BW_PASSWORD",
    "BW_NOINTERACTION",
    "BW_RESPONSE",
    "BW_RAW",
    "BW_PRETTY",
    "BW_QUIET",
    "BW_CLEANEXIT",
    "BITWARDENCLI_APPDATA_DIR",
    "BITWARDENCLI_DEBUG",
    "BITWARDENCLI_CONNECTOR_PORT",
    "NODE_OPTIONS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "NODE_EXTRA_CA_CERTS",
    "NODE_DEBUG",
    "NODE_PATH",
    "NODE_NO_WARNINGS",
    "NODE_REPL_EXTERNAL_MODULE",
    "UV_THREADPOOL_SIZE",
];

/// The environment variable that carries the master password to `bw unlock`.
const PASSWORD_ENV: &str = "BW_PASSWORD";

/// The most a listing may print: tens of thousands of items fit.
pub const STDOUT_CAP: usize = 64 * 1024 * 1024;
/// The most of stderr kept; only its last line is used.
pub const STDERR_CAP: usize = 64 * 1024;
/// How long `bw --version` may take. Node starts slowly on a cold disk.
#[cfg(desktop)]
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// The longest error text shown.
const MAX_ERROR_CHARS: usize = 300;
/// The longest session key `bw unlock --raw` may print. It is 64 bytes in
/// base64 (88 characters).
const MAX_SESSION_KEY_CHARS: usize = 512;

/// One run of `bw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Version,
    /// Point the data folder at the server. Allowed only while logged out.
    ConfigServer(String),
    /// `bw login --apikey`, with the API key in the environment.
    Login,
    /// `bw logout`: forget a login that no longer works.
    Logout,
    /// `bw unlock`, with the master password in the environment.
    Unlock,
    Sync,
    List,
    /// The UUID, already checked by [`validate_entry_id`].
    GetPassword(String),
}

impl Op {
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Op::Version => return vec!["--version".into()],
            Op::ConfigServer(url) => vec!["config".into(), "server".into(), url.clone()],
            Op::Login => vec!["login".into(), "--apikey".into()],
            Op::Logout => vec!["logout".into()],
            Op::Unlock => vec!["unlock".into(), "--passwordenv".into(), PASSWORD_ENV.into(), "--raw".into()],
            Op::Sync => vec!["sync".into()],
            Op::List => vec!["list".into(), "items".into()],
            Op::GetPassword(id) => vec!["get".into(), "password".into(), id.clone()],
        };
        args.push("--nointeraction".into());
        args
    }

    /// The run needs the session key from `bw unlock`.
    fn needs_session(&self) -> bool {
        matches!(self, Op::Sync | Op::List | Op::GetPassword(_))
    }

    /// The run is a network login (or unlock) that counts against the CLI
    /// slots. `--version` does not.
    #[cfg_attr(not(desktop), allow(dead_code))]
    fn needs_slot(&self) -> bool {
        !matches!(self, Op::Version)
    }
}

/// A Bitwarden item id: a UUID, returned in canonical lower-case form.
/// Anything else (an option such as `--raw`, a search text) is refused:
/// `bw get` would search by it.
pub fn validate_entry_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.len() != 36 {
        return Err(format!("{NAME}: '{}' is not a Bitwarden item id", sanitize_display(trimmed, 40)));
    }
    uuid::Uuid::parse_str(trimmed)
        .map(|u| u.hyphenated().to_string())
        .map_err(|_| format!("{NAME}: '{}' is not a Bitwarden item id", sanitize_display(trimmed, 40)))
}

/// The folder that holds every account's `bw` data folder.
pub fn data_root() -> PathBuf {
    crate::app_data_dir().join("pwmanager").join("bitwarden-cli")
}

#[cfg_attr(not(desktop), allow(dead_code))]
/// The `bw` data folder for one account: a stable hash of the server URL
/// and the API key's client id, so a change to either starts from an empty
/// folder, and the user's own `bw` data is never used.
pub fn account_dir(root: &Path, server_url: &str, client_id: &str) -> PathBuf {
    let mut h = Sha256::new();
    h.update(server_url.trim().as_bytes());
    h.update([0u8]);
    h.update(client_id.trim().as_bytes());
    let digest = h.finalize();
    let mut name = String::with_capacity(24);
    for b in digest.iter().take(12) {
        let _ = write!(name, "{b:02x}");
    }
    root.join(name)
}

/// Make the data folder, readable by the user only on Unix.
#[cfg_attr(not(desktop), allow(dead_code))]
fn ensure_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|e| format!("{NAME}: could not create the data folder {}: {}", dir.display(), e.kind()))?;
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| format!("{NAME}: the data folder {} cannot be read: {}", dir.display(), e.kind()))?;
    if !meta.is_dir() {
        return Err(format!("{NAME}: {} is not a folder", dir.display()));
    }
    Ok(())
}

/// Empty the child's environment, then copy back what the allowlist allows
/// from `parent`. `bw`'s and Node's own variables are also removed by name.
pub fn set_base_env(cmd: &mut tokio::process::Command, parent: impl IntoIterator<Item = (OsString, OsString)>) {
    cmd.env_clear();
    for (k, v) in parent {
        if is_inherited_env(&k) {
            cmd.env(k, v);
        }
    }
    for key in BLOCKED_ENV {
        cmd.env_remove(key);
    }
}

/// The secrets one run gets, borrowed for as long as the command is built.
#[derive(Default, Clone, Copy)]
pub struct RunSecrets<'a> {
    pub client_secret: Option<&'a str>,
    pub master_password: Option<&'a str>,
    pub session: Option<&'a str>,
}

/// The command for one run, not yet started, inheriting from `parent_env`
/// only what the allowlist lets through. Pure apart from building the
/// command, so tests can look at its arguments and environment.
pub fn build_command_with_env(
    bin: &Path,
    cfg: &BitwardenCliConfig,
    data_dir: &Path,
    secrets: RunSecrets<'_>,
    op: &Op,
    parent_env: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<tokio::process::Command, String> {
    #[cfg(desktop)]
    let mut cmd = super::process::silent_command(bin);
    #[cfg(not(desktop))]
    let mut cmd = tokio::process::Command::new(bin);

    set_base_env(&mut cmd, parent_env);
    cmd.args(op.args());
    if *op == Op::Version {
        return Ok(cmd);
    }
    cmd.env("BITWARDENCLI_APPDATA_DIR", data_dir);
    cmd.env("BW_NOINTERACTION", "true");
    match op {
        Op::Login => {
            let client_id = cfg.client_id.trim();
            if client_id.is_empty() {
                return Err(format!("{NAME}: no API key client_id is set. Set it in Settings → Password managers."));
            }
            let secret = secrets.client_secret.ok_or_else(|| {
                format!("{NAME}: no API key client_secret is stored. Add it in Settings → Password managers.")
            })?;
            cmd.env("BW_CLIENTID", client_id);
            cmd.env("BW_CLIENTSECRET", secret);
        }
        Op::Unlock => {
            let password = secrets.master_password.ok_or_else(|| {
                if cfg.asks_password() {
                    format!("{NAME}: the master password was not entered.")
                } else {
                    format!("{NAME}: no master password is stored. Add it in Settings → Password managers.")
                }
            })?;
            cmd.env(PASSWORD_ENV, password);
        }
        _ if op.needs_session() => {
            let session = secrets.session.ok_or_else(|| format!("{NAME}: the vault is not unlocked."))?;
            cmd.env("BW_SESSION", session);
        }
        _ => {}
    }
    Ok(cmd)
}

// ---------------------------------------------------------------------------
// Output

#[derive(Deserialize)]
struct RawUri {
    #[serde(default)]
    uri: Option<String>,
}

#[derive(Deserialize)]
struct RawLogin {
    #[serde(default)]
    username: Option<String>,
    /// Only whether there is one: serde skips the value without keeping it.
    #[serde(default)]
    password: Option<IgnoredAny>,
    #[serde(default)]
    uris: Option<Vec<RawUri>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<u8>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    folder_id: Option<String>,
    #[serde(default)]
    login: Option<RawLogin>,
    #[serde(default)]
    deleted_date: Option<IgnoredAny>,
}

/// The Bitwarden item type of a login.
const ITEM_TYPE_LOGIN: u8 = 1;

fn clean_opt(s: Option<String>, max: usize) -> Option<String> {
    s.map(|v| sanitize_display(v.trim(), max)).filter(|v| !v.is_empty())
}

/// The login items with a password in `bw list items` output, metadata
/// only. Items without a valid id, in the trash, of another type or without
/// a password are skipped.
pub fn parse_list(stdout: &[u8]) -> Result<Vec<EntrySummary>, String> {
    let raw: Vec<RawItem> =
        serde_json::from_slice(stdout).map_err(|_| format!("{NAME}: the CLI's list output was not understood"))?;
    let mut out: Vec<EntrySummary> = raw
        .into_iter()
        .filter(|e| e.kind == Some(ITEM_TYPE_LOGIN) && e.deleted_date.is_none())
        .filter_map(|e| {
            let login = e.login?;
            login.password.as_ref()?;
            let id = validate_entry_id(e.id.as_deref()?).ok()?;
            let uri = login.uris.unwrap_or_default().into_iter().find_map(|u| clean_opt(u.uri, 1024));
            Some(EntrySummary {
                id,
                name: clean_opt(e.name, 256).unwrap_or_default(),
                username: clean_opt(login.username, 256),
                uri,
                folder_id: e.folder_id.as_deref().and_then(|f| validate_entry_id(f).ok()),
            })
        })
        .collect();
    out.sort_by_cached_key(|e| e.name.to_lowercase());
    Ok(out)
}

/// The password `bw get password` printed: all of stdout, as it is. `bw`
/// adds no newline, so nothing is trimmed: a password may end in a space.
pub fn parse_password(stdout: &[u8]) -> Result<Zeroizing<String>, String> {
    let text = std::str::from_utf8(stdout).map_err(|_| format!("{NAME}: the entry's password is not valid text"))?;
    if text.is_empty() {
        return Err(format!("{NAME}: the entry has no password"));
    }
    Ok(Zeroizing::new(text.to_owned()))
}

/// The session key `bw unlock --raw` printed. It is base64: anything else is
/// refused, so it can go in an environment variable as it is.
pub fn parse_session(stdout: &[u8]) -> Result<Zeroizing<String>, String> {
    let text = std::str::from_utf8(stdout).map_err(|_| format!("{NAME}: the CLI's unlock output was not understood"))?;
    let key = text.trim();
    let valid = !key.is_empty()
        && key.len() <= MAX_SESSION_KEY_CHARS
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    if !valid {
        return Err(format!("{NAME}: the CLI's unlock output was not understood"));
    }
    Ok(Zeroizing::new(key.to_owned()))
}

/// The version from `bw --version`, e.g. `2025.1.3`.
pub fn parse_version(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    text.split_whitespace().next().map(|v| sanitize_display(v, 40)).filter(|v| !v.is_empty())
}

/// What kind of failure a run's stderr reports, as far as Reach acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliErrorKind {
    /// `bw unlock` did not accept the master password. Asking again may help.
    WrongPassword,
    /// The data folder has no login, or its login no longer works. Logging
    /// in again may help.
    NotLoggedIn,
    Other,
}

/// `bw`'s error, from its stderr, with its kind. `bw` prints one message
/// there; known ones get a plain explanation, anything else is the last
/// line, cleaned and shortened.
pub fn classify_error(stderr: &[u8]) -> (CliErrorKind, String) {
    let text = strip_control(&String::from_utf8_lossy(stderr));
    let detail = text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").to_string();
    let lower = text.to_lowercase();
    let has = |needle: &str| lower.contains(needle);

    let mut kind = CliErrorKind::Other;
    let friendly = if has("invalid master password") {
        kind = CliErrorKind::WrongPassword;
        "the master password was not accepted.".to_string()
    } else if has("you are not logged in") || has("invalid_grant") {
        kind = CliErrorKind::NotLoggedIn;
        "the login has expired.".to_string()
    } else if has("client_id or client_secret is incorrect")
        || has("invalid_client")
        || has("incorrect client_secret")
        || has("incorrect client_id")
    {
        // Bitwarden's text, the OAuth error code, and Vaultwarden's texts.
        "the API key (client_id and client_secret) was not accepted. Copy it again from the web vault: Account settings → Security → Keys → View API key.".to_string()
    } else if has("new device verification") || has("two-step") || has("two factor") {
        "the server asks for more verification. Use the personal API key (client_id and client_secret).".to_string()
    } else if has("no password") {
        "the entry has no password.".to_string()
    } else if has("not found") {
        "entry not found. It may have been deleted, or it is no longer shared with you.".to_string()
    } else if has("certificate") || has("self signed") || has("self-signed") || has("unable_to_verify") {
        "the server's TLS certificate is not trusted.".to_string()
    } else if has("econnrefused") || has("enotfound") || has("eai_again") || has("etimedout") || has("fetcherror") {
        "could not reach the server. Check the server URL and the network.".to_string()
    } else if detail.is_empty() {
        "the CLI failed without saying why.".to_string()
    } else {
        truncate_chars(&detail, MAX_ERROR_CHARS)
    };
    (kind, format!("{NAME}: {friendly}"))
}

// ---------------------------------------------------------------------------
// The provider

/// One `bw` sequence at a time, for every caller: the runs of one sequence
/// share a data file, and `bw` does not lock it.
static SEQUENCE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Remove every account's `bw` data folder: the login tokens and the
/// encrypted copy of the vault. After a settings change that can change the
/// account, the next call logs in again from an empty folder. Waits for a
/// running sequence to end first.
pub async fn reset_logins() {
    let _one = SEQUENCE.lock().await;
    let root = data_root();
    match std::fs::remove_dir_all(&root) {
        Ok(()) => tracing::info!("pwmanager: removed the Bitwarden CLI data folders"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("pwmanager: could not remove {}: {e}", root.display()),
    }
}

/// Bitwarden through `bw`, with the configuration and secrets for one call.
pub(crate) struct BitwardenCli {
    cfg: BitwardenCliConfig,
    secrets: BitwardenCliSecrets,
    enabled: bool,
}

impl BitwardenCli {
    pub(crate) fn new(cfg: BitwardenCliConfig, secrets: BitwardenCliSecrets, enabled: bool) -> Self {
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

    /// Run one `bw` command and return its stdout. The caller holds
    /// [`SEQUENCE`] for every run but `--version`.
    #[cfg(desktop)]
    async fn run_one(
        &self,
        bin: &Path,
        data_dir: &Path,
        op: &Op,
        typed: Option<&Passphrase>,
        session: Option<&str>,
    ) -> Result<Zeroizing<Vec<u8>>, (CliErrorKind, String)> {
        use super::process::{run, RunError};

        let timeout = match op {
            Op::Version => VERSION_TIMEOUT,
            _ => Duration::from_secs(u64::from(self.cfg.timeout_secs())),
        };
        let slot = async {
            if op.needs_slot() {
                super::process::cli_slot().await.map(Some).map_err(|e| format!("{NAME}: {e}"))
            } else {
                Ok(None)
            }
        };
        let (_slot, cmd) = super::passbolt::build_when_ready(slot, || {
            // Opened from its shield only here, and wiped as this returns.
            let typed_password = match op {
                Op::Unlock if self.cfg.asks_password() => typed.map(Passphrase::reveal),
                _ => None,
            };
            let master_password = if self.cfg.asks_password() {
                typed_password.as_ref().map(|p| p.as_str())
            } else {
                self.secrets.master_password.as_ref().map(|p| p.as_str())
            };
            let secrets = RunSecrets {
                client_secret: self.secrets.client_secret.as_ref().map(|s| s.as_str()),
                master_password,
                session,
            };
            build_command_with_env(bin, &self.cfg, data_dir, secrets, op, std::env::vars_os())
        })
        .await
        .map_err(|e| (CliErrorKind::Other, e))?;
        let out = run(cmd, timeout, STDOUT_CAP, STDERR_CAP).await.map_err(|e| {
            let message = match e {
                RunError::Spawn(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    format!("{NAME}: the bw CLI was not found. {INSTALL_HINT}")
                }
                RunError::Spawn(e) => format!("{NAME}: could not start the CLI: {}", e.kind()),
                RunError::Timeout => format!("{NAME}: no answer within {} seconds.", timeout.as_secs()),
                RunError::TooLarge => format!("{NAME}: the CLI printed more than Reach accepts."),
                RunError::Io(e) => format!("{NAME}: reading the CLI's output failed: {}", e.kind()),
            };
            (CliErrorKind::Other, message)
        })?;
        if !out.status.success() {
            return Err(classify_error(&out.stderr));
        }
        Ok(out.stdout)
    }

    /// Log the data folder in with the API key: forget any old login, point
    /// the folder at the server, log in.
    #[cfg(desktop)]
    async fn login(&self, bin: &Path, data_dir: &Path) -> Result<(), Failure> {
        // A login that no longer works must go before the server can be set.
        // Logging out of a folder that has no login fails: that is fine.
        let _ = self.run_one(bin, data_dir, &Op::Logout, None, None).await;
        let url = self.cfg.server_url.trim().to_string();
        self.run_one(bin, data_dir, &Op::ConfigServer(url), None, None).await.map_err(|(_, m)| Failure::Other(m))?;
        self.run_one(bin, data_dir, &Op::Login, None, None).await.map_err(|(_, m)| Failure::Other(m))?;
        tracing::info!("pwmanager: Bitwarden CLI logged in with the API key");
        Ok(())
    }

    /// `bw unlock`: the session key, or `None` when the folder must log in
    /// first.
    #[cfg(desktop)]
    async fn unlock(&self, bin: &Path, data_dir: &Path, typed: Option<&Passphrase>) -> Result<Option<Zeroizing<String>>, Failure> {
        match self.run_one(bin, data_dir, &Op::Unlock, typed, None).await {
            Ok(out) => Ok(Some(parse_session(&out)?)),
            Err((CliErrorKind::NotLoggedIn, _)) => Ok(None),
            Err((CliErrorKind::WrongPassword, m)) => Err(Failure::WrongPassphrase(m)),
            Err((CliErrorKind::Other, m)) => Err(Failure::Other(m)),
        }
    }

    /// Log in, then unlock: the session key.
    #[cfg(desktop)]
    async fn login_and_unlock(&self, bin: &Path, data_dir: &Path, typed: Option<&Passphrase>) -> Result<Zeroizing<String>, Failure> {
        self.login(bin, data_dir).await?;
        self.unlock(bin, data_dir, typed)
            .await?
            .ok_or_else(|| Failure::Other(format!("{NAME}: the login did not work. Try again.")))
    }

    /// Unlock (logging in first if the folder needs it), sync, then run
    /// `op` and return its stdout.
    #[cfg(desktop)]
    async fn call(&self, op: &Op, typed: Option<&Passphrase>) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let bin = super::cli::resolve_binary(&SPEC, self.cfg.cli_path.as_deref())?;
        if self.cfg.server_url.trim().is_empty() {
            return Err(Failure::Other(format!("{NAME}: no server URL is set. Set it in Settings → Password managers.")));
        }
        let data_dir = account_dir(&data_root(), &self.cfg.server_url, &self.cfg.client_id);
        let _one = SEQUENCE.lock().await;
        ensure_dir(&data_dir)?;

        let mut session = match self.unlock(&bin, &data_dir, typed).await? {
            Some(session) => session,
            None => self.login_and_unlock(&bin, &data_dir, typed).await?,
        };
        match self.run_one(&bin, &data_dir, &Op::Sync, None, Some(session.as_str())).await {
            Ok(_) => {}
            Err((CliErrorKind::NotLoggedIn, _)) => {
                // The tokens expired (a rotated API key, say): log in again,
                // unlock with the new login and sync.
                session = self.login_and_unlock(&bin, &data_dir, typed).await?;
                self.run_one(&bin, &data_dir, &Op::Sync, None, Some(session.as_str())).await.map_err(|(_, m)| Failure::Other(m))?;
            }
            Err((_, m)) => return Err(Failure::Other(m)),
        }
        self.run_one(&bin, &data_dir, op, None, Some(session.as_str())).await.map_err(|(_, m)| Failure::Other(m))
    }

    /// `bw --version`, with no login.
    #[cfg(desktop)]
    async fn version(&self, bin: &Path) -> Option<String> {
        let out = self.run_one(bin, Path::new(""), &Op::Version, None, None).await.ok()?;
        parse_version(&out)
    }

    #[cfg(not(desktop))]
    async fn version(&self, _bin: &Path) -> Option<String> {
        None
    }

    #[cfg(not(desktop))]
    async fn call(&self, _op: &Op, _typed: Option<&Passphrase>) -> Result<Zeroizing<Vec<u8>>, Failure> {
        Err(Failure::Other(format!("{NAME}: available on desktop only")))
    }
}

impl PasswordManager for BitwardenCli {
    async fn status(&self) -> ProviderStatus {
        let mut status = ProviderStatus {
            id: ProviderId::BitwardenCli.as_str().into(),
            name: NAME.into(),
            enabled: self.enabled,
            available: false,
            configured: self.configured(),
            version: None,
            detail: None,
        };
        if !cfg!(desktop) {
            status.detail = Some("Available on desktop only".into());
            return status;
        }
        match super::cli::resolve_binary(&SPEC, self.cfg.cli_path.as_deref()) {
            Ok(bin) => {
                status.available = true;
                status.detail = Some(bin.display().to_string());
                // Running the binary waits until the feature is on.
                if self.enabled {
                    status.version = self.version(&bin).await;
                }
            }
            Err(e) => status.detail = Some(e),
        }
        status
    }

    fn passphrase_prompt(&self) -> Option<u32> {
        self.cfg.asks_password().then(|| self.cfg.remember_secs())
    }

    fn server_host(&self) -> Option<String> {
        let url = reqwest::Url::parse(self.cfg.server_url.trim()).ok()?;
        url.host_str().map(|h| sanitize_display(h, 253)).filter(|h| !h.is_empty())
    }

    async fn list(&self, passphrase: Option<&Passphrase>) -> Result<Vec<EntrySummary>, Failure> {
        let out = self.call(&Op::List, passphrase).await?;
        Ok(parse_list(&out)?)
    }

    async fn resolve(&self, entry_id: &str, passphrase: Option<&Passphrase>) -> Result<Zeroizing<String>, Failure> {
        let id = validate_entry_id(entry_id)?;
        let out = self.call(&Op::GetPassword(id), passphrase).await?;
        Ok(parse_password(&out)?)
    }
}

#[cfg(test)]
#[path = "bitwarden_cli_tests.rs"]
mod tests;
