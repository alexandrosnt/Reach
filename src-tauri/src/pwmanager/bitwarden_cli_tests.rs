use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use super::*;
use crate::pwmanager::config::PassphraseMode;

const UUID: &str = "0b9f3c47-8a35-4b7e-9d2f-1c5e6a7b8c9d";
const FOLDER: &str = "5a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const CLIENT_ID: &str = "user.11111111-2222-4333-8444-555555555555";
const CLIENT_SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123";
const MASTER: &str = "correct horse battery staple";
const SESSION: &str = "c2Vzc2lvbi1rZXktZm9yLXRlc3Rz+/==";

fn cfg(mode: PassphraseMode) -> BitwardenCliConfig {
    BitwardenCliConfig {
        cli_path: None,
        server_url: "https://vault.example.com".into(),
        client_id: CLIENT_ID.into(),
        timeout_secs: 45,
        password_mode: mode,
        password_remember_secs: 0,
    }
}

fn data_dir() -> &'static Path {
    Path::new("/reach-data/pwmanager/bitwarden-cli/0123456789ab")
}

/// Reach's environment as the tests pretend it is: what Node needs, and
/// things that must not reach `bw`.
const PARENT_ENV: &[(&str, &str)] = &[
    ("PATH", "/usr/bin"),
    ("SystemRoot", "C:\\Windows"),
    ("HOME", "/home/me"),
    ("APPDATA", "C:\\Users\\me\\AppData\\Roaming"),
    ("https_proxy", "http://proxy.example:3128"),
    ("NODE_OPTIONS", "--require /tmp/evil.js"),
    ("NODE_TLS_REJECT_UNAUTHORIZED", "0"),
    ("NODE_EXTRA_CA_CERTS", "/tmp/evil-ca.pem"),
    ("BW_SESSION", "inherited-session"),
    ("BW_CLIENTSECRET", "inherited-secret"),
    ("BW_PASSWORD", "inherited-password"),
    ("BITWARDENCLI_APPDATA_DIR", "/home/me/.config/Bitwarden CLI"),
    ("BITWARDENCLI_DEBUG", "true"),
    ("SSL_CERT_FILE", "/tmp/evil-ca.pem"),
];

fn parent_env() -> Vec<(OsString, OsString)> {
    PARENT_ENV.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
}

fn secrets() -> RunSecrets<'static> {
    RunSecrets { client_secret: Some(CLIENT_SECRET), master_password: Some(MASTER), session: Some(SESSION) }
}

type Env = HashMap<String, Option<OsString>>;

fn build_with(c: &BitwardenCliConfig, s: RunSecrets<'_>, op: &Op) -> Result<(Vec<String>, Env), String> {
    let cmd = build_command_with_env(Path::new("/usr/bin/bw"), c, data_dir(), s, op, parent_env())?;
    let std = cmd.as_std();
    let args = std.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let envs = std
        .get_envs()
        .map(|(k, v)| (k.to_string_lossy().to_uppercase(), v.map(|v| v.to_os_string())))
        .collect();
    Ok((args, envs))
}

fn build(op: &Op) -> (Vec<String>, Env) {
    build_with(&cfg(PassphraseMode::Stored), secrets(), op).unwrap()
}

fn env(envs: &Env, key: &str) -> Option<String> {
    envs.get(key).cloned().flatten().map(|v| v.to_string_lossy().into_owned())
}

fn assert_no_secret_in_args(args: &[String]) {
    for a in args {
        for secret in [CLIENT_SECRET, MASTER, SESSION] {
            assert!(!a.contains(secret), "secret in argument {a:?}");
        }
    }
}

#[test]
fn entry_ids_must_be_uuids() {
    assert_eq!(validate_entry_id(UUID).unwrap(), UUID);
    assert_eq!(validate_entry_id(&UUID.to_uppercase()).unwrap(), UUID, "re-formatted lower case");
    for bad in ["", "--raw", "-x", "github", "0b9f3c478a354b7e9d2f1c5e6a7b8c9d", "{0b9f3c47-8a35-4b7e-9d2f-1c5e6a7b8c9d}", "0b9f3c47-8a35-4b7e-9d2f-1c5e6a7b8c9d --raw"] {
        assert!(validate_entry_id(bad).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn every_run_but_version_is_non_interactive_and_isolated() {
    for op in [
        Op::ConfigServer("https://vault.example.com".into()),
        Op::Login,
        Op::Logout,
        Op::Unlock,
        Op::Sync,
        Op::List,
        Op::GetPassword(UUID.into()),
    ] {
        let (args, envs) = build(&op);
        assert_no_secret_in_args(&args);
        assert_eq!(args.last().map(String::as_str), Some("--nointeraction"), "{op:?}: {args:?}");
        assert_eq!(env(&envs, "BW_NOINTERACTION").as_deref(), Some("true"), "{op:?}");
        assert_eq!(env(&envs, "BITWARDENCLI_APPDATA_DIR").map(std::path::PathBuf::from).as_deref(), Some(data_dir()), "{op:?}");
    }
    let (args, envs) = build(&Op::Version);
    assert_eq!(args, ["--version"]);
    assert_eq!(env(&envs, "BITWARDENCLI_APPDATA_DIR"), None);
}

#[test]
fn each_secret_goes_only_to_the_run_that_needs_it() {
    let (args, envs) = build(&Op::Login);
    assert_eq!(&args[..2], ["login", "--apikey"]);
    assert_eq!(env(&envs, "BW_CLIENTID").as_deref(), Some(CLIENT_ID));
    assert_eq!(env(&envs, "BW_CLIENTSECRET").as_deref(), Some(CLIENT_SECRET));
    assert_eq!(env(&envs, "BW_PASSWORD"), None);
    assert_eq!(env(&envs, "BW_SESSION"), None);

    let (args, envs) = build(&Op::Unlock);
    assert_eq!(&args[..4], ["unlock", "--passwordenv", "BW_PASSWORD", "--raw"]);
    assert_eq!(env(&envs, "BW_PASSWORD").as_deref(), Some(MASTER));
    assert_eq!(env(&envs, "BW_CLIENTSECRET"), None);
    assert_eq!(env(&envs, "BW_SESSION"), None);

    for op in [Op::Sync, Op::List, Op::GetPassword(UUID.into())] {
        let (_, envs) = build(&op);
        assert_eq!(env(&envs, "BW_SESSION").as_deref(), Some(SESSION), "{op:?}");
        assert_eq!(env(&envs, "BW_PASSWORD"), None, "{op:?}");
        assert_eq!(env(&envs, "BW_CLIENTSECRET"), None, "{op:?}");
    }

    let (args, envs) = build(&Op::GetPassword(UUID.into()));
    assert_eq!(&args[..3], ["get", "password", UUID]);
    for key in ["BW_PASSWORD", "BW_CLIENTSECRET", "BW_CLIENTID"] {
        assert_eq!(env(&envs, key), None, "{key}");
    }
}

#[test]
fn the_child_inherits_only_the_allowlist() {
    let (_, envs) = build(&Op::List);
    assert_eq!(env(&envs, "PATH").as_deref(), Some("/usr/bin"));
    assert_eq!(env(&envs, "HOME").as_deref(), Some("/home/me"));
    assert_eq!(env(&envs, "HTTPS_PROXY").as_deref(), Some("http://proxy.example:3128"));
    for key in ["NODE_OPTIONS", "NODE_TLS_REJECT_UNAUTHORIZED", "NODE_EXTRA_CA_CERTS", "BITWARDENCLI_DEBUG", "SSL_CERT_FILE"] {
        assert_eq!(env(&envs, key), None, "{key} got through");
    }
    // Reach's own values win over inherited ones.
    assert_eq!(env(&envs, "BW_SESSION").as_deref(), Some(SESSION));
    assert_ne!(env(&envs, "BITWARDENCLI_APPDATA_DIR").as_deref(), Some("/home/me/.config/Bitwarden CLI"));
}

#[test]
fn missing_secrets_are_plain_errors() {
    let none = RunSecrets::default();
    let asked = build_with(&cfg(PassphraseMode::Ask), none, &Op::Unlock).unwrap_err();
    assert!(asked.contains("not entered"), "{asked}");
    let stored = build_with(&cfg(PassphraseMode::Stored), none, &Op::Unlock).unwrap_err();
    assert!(stored.contains("no master password is stored"), "{stored}");
    assert!(build_with(&cfg(PassphraseMode::Stored), none, &Op::Login).unwrap_err().contains("client_secret"));
    assert!(build_with(&cfg(PassphraseMode::Stored), none, &Op::List).is_err());
    let mut no_id = cfg(PassphraseMode::Stored);
    no_id.client_id.clear();
    assert!(build_with(&no_id, secrets(), &Op::Login).unwrap_err().contains("client_id"));
}

#[test]
fn a_listing_keeps_metadata_of_login_items_with_a_password() {
    let out = format!(
        r#"[
        {{"object":"item","id":"{UUID}","folderId":"{FOLDER}","type":1,"name":"  Web 01 ",
          "login":{{"username":"root","password":"s3cret-password","totp":"JBSWY3DP","uris":[{{"match":null,"uri":null}},{{"uri":"https://web01.example.com"}}]}},
          "notes":"secret notes","deletedDate":null}},
        {{"id":"22222222-2222-4222-8222-222222222222","type":1,"name":"No password","login":{{"username":"x","password":null}}}},
        {{"id":"33333333-3333-4333-8333-333333333333","type":2,"name":"A note","secureNote":{{"type":0}}}},
        {{"id":"44444444-4444-4444-8444-444444444444","type":1,"name":"In trash","login":{{"password":"p"}},"deletedDate":"2026-01-01T00:00:00Z"}},
        {{"id":"--raw","type":1,"name":"Bad id","login":{{"password":"p"}}}},
        {{"id":"55555555-5555-4555-8555-555555555555","type":1,"name":"alpha\u001b[31m","folderId":"not-a-uuid","login":{{"password":"p"}}}}
    ]"#
    );
    let list = parse_list(out.as_bytes()).unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0].name, "alpha[31m", "sorted by name, control characters dropped");
    assert_eq!(list[0].folder_id, None);
    assert_eq!(list[1].id, UUID);
    assert_eq!(list[1].name, "Web 01");
    assert_eq!(list[1].username.as_deref(), Some("root"));
    assert_eq!(list[1].uri.as_deref(), Some("https://web01.example.com"));
    assert_eq!(list[1].folder_id.as_deref(), Some(FOLDER));
    let shown = format!("{list:?}");
    for secret in ["s3cret-password", "JBSWY3DP", "secret notes"] {
        assert!(!shown.contains(secret), "{secret} kept");
    }
    assert!(parse_list(b"You are not logged in.").is_err());
}

#[test]
fn the_password_is_taken_as_it_is() {
    assert_eq!(parse_password(b"pa ss ").unwrap().as_str(), "pa ss ");
    assert!(parse_password(b"").is_err());
    assert!(parse_password(&[0xff, 0xfe]).is_err());
}

#[test]
fn session_keys_must_be_base64() {
    assert_eq!(parse_session(format!("{SESSION}\n").as_bytes()).unwrap().as_str(), SESSION);
    for bad in ["", "abc def", "abc\nBW_PASSWORD=x", "--raw", "key;rm -rf"] {
        assert!(parse_session(bad.as_bytes()).is_err(), "accepted {bad:?}");
    }
    assert!(parse_session("A".repeat(600).as_bytes()).is_err());
}

#[test]
fn versions_are_read() {
    assert_eq!(parse_version(b"2025.1.3\n").as_deref(), Some("2025.1.3"));
    assert_eq!(parse_version(b""), None);
}

#[test]
fn errors_are_recognised() {
    let kind = |s: &str| classify_error(s.as_bytes()).0;
    assert_eq!(kind("Invalid master password."), CliErrorKind::WrongPassword);
    assert_eq!(kind("You are not logged in."), CliErrorKind::NotLoggedIn);
    assert_eq!(kind("invalid_grant"), CliErrorKind::NotLoggedIn);
    assert_eq!(kind("Not found."), CliErrorKind::Other);

    let msg = |s: &str| classify_error(s.as_bytes()).1;
    assert!(msg("client_id or client_secret is incorrect. Try again.").contains("API key"));
    assert!(msg("Incorrect client_secret").contains("API key"), "Vaultwarden");
    assert!(msg("Incorrect client_id").contains("API key"), "Vaultwarden");
    assert!(msg("FetchError: request to https://localhost:9/identity/connect/token failed, reason: connect ECONNREFUSED 127.0.0.1:9")
        .contains("could not reach"));
    assert!(msg("Error: self-signed certificate in certificate chain").contains("TLS certificate"));
    assert!(msg("Not found.").contains("entry not found"));
    assert!(msg("").contains("without saying why"));
    let long = msg(&format!("weird\n{}", "x".repeat(1000)));
    assert!(long.starts_with(NAME) && long.chars().count() < 400, "{long}");
}

#[test]
fn each_account_has_its_own_data_folder() {
    let root = Path::new("/data");
    let a = account_dir(root, "https://vault.example.com", CLIENT_ID);
    assert_eq!(a, account_dir(root, " https://vault.example.com ", CLIENT_ID), "stable");
    assert_ne!(a, account_dir(root, "https://vault.bitwarden.com", CLIENT_ID), "server");
    assert_ne!(a, account_dir(root, "https://vault.example.com", "user.99999999-2222-4333-8444-555555555555"), "client_id");
    assert_eq!(a.parent(), Some(root));
    // The folder name does not give the client_id away.
    assert!(!a.to_string_lossy().contains("11111111"));
}

#[test]
fn the_cli_must_be_named_bw() {
    let dir = std::env::temp_dir();
    assert!(crate::pwmanager::cli::check_path_shape(&SPEC, &dir.join("bw")).is_ok());
    assert!(crate::pwmanager::cli::check_path_shape(&SPEC, &dir.join("BW.EXE")).is_ok());
    for bad in ["bw.cmd", "bw.js", "bw.ps1", "passbolt"] {
        assert!(crate::pwmanager::cli::check_path_shape(&SPEC, &dir.join(bad)).is_err(), "accepted {bad}");
    }
    assert!(crate::pwmanager::cli::check_path_shape(&SPEC, Path::new("bw")).is_err(), "relative");
}

#[test]
fn it_counts_as_configured_only_with_everything_a_login_needs() {
    let full = BitwardenCliSecrets {
        client_secret: Some(Zeroizing::new(CLIENT_SECRET.into())),
        master_password: Some(Zeroizing::new(MASTER.into())),
    };
    assert!(BitwardenCli::new(cfg(PassphraseMode::Stored), full.clone(), true).configured());
    let no_password = BitwardenCliSecrets { master_password: None, ..full.clone() };
    assert!(!BitwardenCli::new(cfg(PassphraseMode::Stored), no_password.clone(), true).configured());
    assert!(BitwardenCli::new(cfg(PassphraseMode::Ask), no_password, true).configured(), "asked when needed");
    let no_secret = BitwardenCliSecrets { client_secret: None, ..full.clone() };
    assert!(!BitwardenCli::new(cfg(PassphraseMode::Stored), no_secret, true).configured());
    let mut no_server = cfg(PassphraseMode::Stored);
    no_server.server_url.clear();
    assert!(!BitwardenCli::new(no_server, full, true).configured());
}

#[test]
fn the_prompt_names_the_server_and_the_remember_time() {
    let mut c = cfg(PassphraseMode::Ask);
    c.password_remember_secs = 900;
    let p = BitwardenCli::new(c, BitwardenCliSecrets::default(), true);
    assert_eq!(p.passphrase_prompt(), Some(900));
    assert_eq!(p.server_host().as_deref(), Some("vault.example.com"));
    let stored = BitwardenCli::new(cfg(PassphraseMode::Stored), BitwardenCliSecrets::default(), true);
    assert_eq!(stored.passphrase_prompt(), None);
}

/// Runs the real `bw` against a Bitwarden or Vaultwarden server. Ignored by
/// default. Set `REACH_BW_LIVE` to a JSON file with `server`, `client_id`,
/// `client_secret`, `master` and `web` (the id of a login item whose
/// password is `S3cret pass! `), and `REACH_BW_CLI` to the `bw` binary.
/// The test uses a new Reach data folder in the temp folder.
#[cfg(desktop)]
#[tokio::test]
#[ignore]
async fn live_list_and_resolve() {
    let seed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(std::env::var("REACH_BW_LIVE").expect("REACH_BW_LIVE")).unwrap()).unwrap();
    let field = |k: &str| seed[k].as_str().unwrap().to_string();
    crate::set_app_data_dir(std::env::temp_dir().join(format!("reach-bw-live-{}", uuid::Uuid::new_v4())));
    let cfg = BitwardenCliConfig {
        cli_path: Some(std::env::var("REACH_BW_CLI").expect("REACH_BW_CLI")),
        server_url: field("server"),
        client_id: field("client_id"),
        timeout_secs: 120,
        password_mode: PassphraseMode::Stored,
        password_remember_secs: 0,
    };
    let secrets = |master: &str| BitwardenCliSecrets {
        client_secret: Some(Zeroizing::new(field("client_secret"))),
        master_password: Some(Zeroizing::new(master.into())),
    };

    let p = BitwardenCli::new(cfg.clone(), secrets(&field("master")), true);
    assert!(p.status().await.version.is_some(), "bw --version");
    // A new data folder: unlock says "not logged in", so this logs in first.
    let list = p.list(None).await.unwrap();
    let web = list.iter().find(|e| e.id == field("web")).expect("web item listed");
    assert_eq!(web.username.as_deref(), Some("root"));
    assert!(list.iter().all(|e| e.name != "A note" && e.name != "No password"), "{list:?}");
    assert_eq!(p.resolve(&field("web"), None).await.unwrap().as_str(), "S3cret pass! ");
    // The folder is logged in now: no second login.
    assert_eq!(p.resolve(&field("web"), None).await.unwrap().as_str(), "S3cret pass! ");

    let missing = p.resolve("00000000-0000-4000-8000-000000000000", None).await.unwrap_err();
    assert!(matches!(&missing, Failure::Other(m) if m.contains("entry not found")), "{missing:?}");

    let wrong = BitwardenCli::new(cfg.clone(), secrets("wrong password"), true);
    let err = wrong.list(None).await.unwrap_err();
    assert!(matches!(&err, Failure::WrongPassphrase(_)), "{err:?}");

    // A logged-out folder logs in again by itself.
    reset_logins().await;
    assert_eq!(p.resolve(&field("web"), None).await.unwrap().as_str(), "S3cret pass! ");

    let mut bad_key = secrets(&field("master"));
    bad_key.client_secret = Some(Zeroizing::new("WrongSecret0123".into()));
    reset_logins().await;
    let err = BitwardenCli::new(cfg, bad_key, true).list(None).await.unwrap_err();
    assert!(matches!(&err, Failure::Other(m) if m.contains("API key")), "{err:?}");
}
