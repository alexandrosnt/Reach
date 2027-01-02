//! The rules for a password manager's command-line tool that do not depend on
//! which manager it is: which file may run, what environment it inherits,
//! and how its error output is cleaned before it is shown.
//!
//! Each CLI provider describes its tool with a [`CliSpec`] and calls the
//! functions here. The rules are the same for every provider, because every
//! tool is handed the user's secrets:
//!
//! - The binary has one of the names in [`CliSpec::file_names`] (no
//!   `.cmd`, `.bat` or other script that an interpreter runs with the
//!   secrets). It is on this computer (no `\\server\share` path).
//! - On Unix the file and its folder belong to the user or to root and no
//!   one else can write to them. On Windows the same is read from the
//!   owner and the access list (`super::winacl`).
//! - The child inherits only [`INHERITED_ENV`] from Reach's environment.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::sanitize_display;

/// What Reach knows about one provider's command-line tool.
#[derive(Debug, Clone, Copy)]
pub struct CliSpec {
    /// The provider's display name, at the start of every error.
    pub provider: &'static str,
    /// The program name to find on PATH.
    pub program: &'static str,
    /// The file names the binary may have, compared without regard to case.
    pub file_names: &'static [&'static str],
    /// How to install the tool, added to "not found" errors.
    pub install_hint: &'static str,
}

/// What a CLI inherits from Reach's environment, and nothing more. Names
/// are matched exactly on Unix and without regard to case on Windows, where
/// `Path` and `PATH` are the same variable.
pub const INHERITED_ENV: &[&str] = &[
    // Finding programs and the system. Networking on Windows needs
    // SystemRoot (DNS, the certificate store).
    "PATH",
    "SystemRoot",
    "SYSTEMROOT",
    "windir",
    "SystemDrive",
    // Temporary files, and where a CLI's own configuration file is found.
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOME",
    "XDG_CONFIG_HOME",
    // A proxy between this computer and the server.
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// Whether `name` is in [`INHERITED_ENV`].
pub fn is_inherited_env(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else { return false };
    if cfg!(windows) {
        INHERITED_ENV.iter().any(|k| k.eq_ignore_ascii_case(name))
    } else {
        INHERITED_ENV.contains(&name)
    }
}

/// A path that names a network location (`\\server\share\…`, `//server/…`,
/// `\\?\UNC\…`). Opening one makes Windows sign in to that server with the
/// user's NTLM credentials, so such paths are refused before anything
/// touches them.
pub fn is_network_path(path: &str) -> bool {
    let p = path.trim_start();
    let mut chars = p.chars();
    matches!((chars.next(), chars.next()), (Some('\\' | '/'), Some('\\' | '/')))
}

/// The checks on a CLI path that need no file system: absolute, on this
/// computer, and with one of the names in the spec.
pub fn check_path_shape(spec: &CliSpec, path: &Path) -> Result<(), String> {
    let name = spec.provider;
    if is_network_path(&path.to_string_lossy()) {
        return Err(format!("{name}: the CLI must be on this computer, not on a network share"));
    }
    if !path.is_absolute() {
        return Err(format!("{name}: the CLI path must be absolute"));
    }
    let file = path.file_name().and_then(OsStr::to_str).unwrap_or("");
    if !spec.file_names.iter().any(|n| n.eq_ignore_ascii_case(file)) {
        return Err(format!(
            "{name}: the CLI must be the {program} program itself (a file named {names}), not '{}'",
            sanitize_display(file, 80),
            program = spec.program,
            names = spec.file_names.join(" or "),
        ));
    }
    Ok(())
}

/// The checks that look at the file: it exists and is a file, and neither
/// it nor its folder can be changed by anyone but the user or the system
/// (root on Unix; LocalSystem, Administrators or TrustedInstaller on
/// Windows). Returns the path to run: on Unix the real file behind any
/// symlink, so what runs is what was checked.
pub fn check_file(spec: &CliSpec, path: &Path) -> Result<PathBuf, String> {
    check_path_shape(spec, path)?;
    let name = spec.provider;
    if !path.is_file() {
        return Err(format!("{name}: no CLI at {}. {}", path.display(), spec.install_hint));
    }
    #[cfg(unix)]
    {
        let real = std::fs::canonicalize(path)
            .map_err(|e| format!("{name}: the CLI at {} cannot be read: {}", path.display(), e.kind()))?;
        check_unix_owner(name, &real, "the CLI")?;
        for dir in [real.parent(), path.parent()].into_iter().flatten() {
            check_unix_owner(name, dir, "the CLI's folder")?;
        }
        Ok(real)
    }
    #[cfg(windows)]
    {
        // A link (winget's Links folder) is checked with the file it leads
        // to; the link itself is what runs, and its folder is checked too.
        let real = std::fs::canonicalize(path)
            .map_err(|e| format!("{name}: the CLI at {} cannot be read: {}", path.display(), e.kind()))?;
        super::winacl::check_not_replaceable(name, &real, "the CLI")?;
        for dir in [real.parent(), path.parent()].into_iter().flatten() {
            super::winacl::check_not_replaceable(name, dir, "the CLI's folder")?;
        }
        Ok(path.to_path_buf())
    }
    #[cfg(not(any(unix, windows)))]
    Ok(path.to_path_buf())
}

/// Owned by the user running Reach or by root, and not writable by its group
/// or by others: otherwise someone else could swap in their own program and
/// be handed the secrets.
#[cfg(unix)]
pub(crate) fn check_unix_owner(name: &str, path: &Path, what: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("{name}: {what} at {} cannot be read: {}", path.display(), e.kind()))?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me && meta.uid() != 0 {
        return Err(format!("{name}: {what} at {} belongs to another user", path.display()));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "{name}: {what} at {} can be changed by other users (group or world writable)",
            path.display()
        ));
    }
    Ok(())
}

/// The CLI binary: the configured path, or the program found on PATH.
/// Always an absolute path to an existing file that passed [`check_file`].
pub fn resolve_binary(spec: &CliSpec, cli_path: Option<&str>) -> Result<PathBuf, String> {
    match cli_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => check_file(spec, Path::new(p)),
        None => {
            let found = which::which(spec.program).map_err(|_| {
                format!("{}: the {} CLI was not found. {}", spec.provider, spec.program, spec.install_hint)
            })?;
            let found = if found.is_absolute() { found } else { std::path::absolute(&found).unwrap_or(found) };
            // On Windows PATHEXT also finds a .cmd or .bat, and a PATH entry
            // may be a network share: the same rules as a path set in
            // Settings.
            check_file(spec, &found)
        }
    }
}

/// Drop ANSI escape sequences and every control character but newlines.
pub fn strip_control(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ params… final byte (0x40–0x7e). Other escapes: ESC
            // and the next character.
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if c == '\n' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// At most `max` characters, with `…` when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}
