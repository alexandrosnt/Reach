use super::*;
use crate::pwmanager::config::PassphraseMode;

/// A sync answer made with Node's crypto (see the crypto tests): the master
/// password is "correct horse battery staple", PBKDF2 with 5,000 iterations.
const SYNC: &str = include_str!("bitwarden_tests_sync.json");
const PASSWORD: &str = "correct horse battery staple";

fn keys(sync: &Sync) -> Result<Keys, Failure> {
    let kdf = Kdf::from_server(0, 5000, None, None).unwrap();
    let mk = kdf.master_key(PASSWORD, &sync.profile.email).unwrap();
    Keys::open(&mk, &sync.profile, true)
}

fn cipher<'a>(sync: &'a Sync, id: &str) -> &'a Cipher {
    sync.ciphers.iter().find(|c| c.id.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(id))).unwrap()
}

fn cfg(mode: PassphraseMode) -> BitwardenConfig {
    BitwardenConfig {
        cli_path: None,
        server_url: "https://vault.example.com".into(),
        client_id: "user.146578cc-7ce6-4d5c-9178-a53181647b49".into(),
        timeout_secs: 30,
        password_mode: mode,
        password_remember_secs: 300,
    }
}

fn secrets(master: Option<&str>) -> BitwardenSecrets {
    BitwardenSecrets {
        client_secret: Some(Zeroizing::new("AbCdEf0123".into())),
        master_password: master.map(|m| Zeroizing::new(m.into())),
    }
}

#[test]
fn entry_ids_must_be_uuids() {
    assert_eq!(
        validate_entry_id(" C624A7FA-4C01-444F-881A-63EB425055BC ").unwrap(),
        "c624a7fa-4c01-444f-881a-63eb425055bc"
    );
    for bad in ["", "../sync", "c624a7fa4c01444f881a63eb425055bc", "c624a7fa-4c01-444f-881a-63eb425055b?"] {
        assert!(validate_entry_id(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_cloud_has_its_own_hosts_and_a_self_hosted_server_has_paths() {
    let us = endpoints("https://vault.bitwarden.com/").unwrap();
    assert_eq!((us.identity.as_str(), us.api.as_str()), ("https://identity.bitwarden.com", "https://api.bitwarden.com"));
    let eu = endpoints("https://vault.bitwarden.eu").unwrap();
    assert_eq!((eu.identity.as_str(), eu.api.as_str()), ("https://identity.bitwarden.eu", "https://api.bitwarden.eu"));
    let own = endpoints("https://example.com/vw/").unwrap();
    assert_eq!((own.identity.as_str(), own.api.as_str()), ("https://example.com/vw/identity", "https://example.com/vw/api"));
    assert!(endpoints("").unwrap_err().contains("no server URL"));
    assert!(endpoints("http://example.com").unwrap_err().contains("https://"));
    assert!(endpoints("not a url").is_err());
    // Test builds only: the live test talks to a local server.
    assert!(endpoints("http://127.0.0.1:8087").is_ok());
}

#[test]
fn the_device_id_is_a_stable_uuid_for_each_account() {
    let a = device_id("https://vault.example.com", "user.1");
    assert_eq!(a, device_id(" https://vault.example.com", "user.1 "));
    assert_ne!(a, device_id("https://vault.example.com", "user.2"));
    assert_ne!(a, device_id("https://other.example.com", "user.1"));
    let u = uuid::Uuid::parse_str(&a).unwrap();
    assert_eq!(u.get_version_num(), 4);
    assert_eq!(u.hyphenated().to_string(), a);
}

#[test]
fn the_form_body_encodes_every_reserved_byte() {
    let body = form_body(&[("client_secret", "a+b/c=d&e f"), ("deviceName", "Reach"), ("x", "ž~")]);
    assert_eq!(body.as_str(), "client_secret=a%2Bb%2Fc%3Dd%26e%20f&deviceName=Reach&x=%C5%BE~");
}

#[test]
fn errors_are_explained() {
    let bw = br#"{"error":"invalid_client","error_description":"invalid_client"}"#;
    assert!(error_message(400, bw, true).contains("API key"));
    let vw = br#"{"message":"Incorrect client_secret","error":"","error_description":""}"#;
    assert!(error_message(400, vw, true).contains("API key"), "Vaultwarden");
    let vw_id = br#"{"message":"Incorrect client_id","error":"","error_description":""}"#;
    assert!(error_message(400, vw_id, true).contains("API key"), "Vaultwarden");
    let other = br#"{"message":"No client version","error":"","error_description":""}"#;
    assert!(!error_message(400, other, true).contains("API key"), "another login error");
    assert!(error_message(401, b"", true).contains("API key"));
    assert!(!error_message(400, vw, false).contains("API key"), "only the login has an API key");
    assert!(error_message(429, b"", false).contains("too many requests"));
    assert!(error_message(404, b"", false).contains("does not know this address"));
    assert!(error_message(401, b"", false).contains("access token"));
    let other = error_message(500, br#"{"message":"boom\u001b[31m"}"#, false);
    assert_eq!(other, "Bitwarden: the server answered 500: boom[31m");
    assert_eq!(error_message(502, b"<html>", false), "Bitwarden: the server answered 502");
    let vw_missing = br#"{"message":"Cipher doesn't exist","error":"","error_description":""}"#;
    assert_eq!(error_message(400, vw_missing, false), "Bitwarden: the server answered 400: Cipher doesn't exist");
}

#[test]
fn a_missing_item_is_told_apart_from_other_errors() {
    assert!(is_missing_item(404, b""));
    assert!(is_missing_item(400, br#"{"message":"Cipher doesn't exist","error":""}"#), "Vaultwarden");
    assert!(!is_missing_item(400, br#"{"message":"Something else"}"#));
    assert!(!is_missing_item(500, br#"{"message":"Cipher doesn't exist"}"#));
}

#[test]
fn the_login_answer_is_read_in_pascal_case() {
    let t: TokenResponse = serde_json::from_str(
        r#"{"access_token":"tok","Kdf":1,"KdfIterations":3,"KdfMemory":64,"KdfParallelism":4,
            "UserDecryptionOptions":{"masterPasswordUnlock":{"salt":"a@b.c"}},"Key":"2.x|y|z"}"#,
    )
    .unwrap();
    assert_eq!(t.kdf().unwrap().unwrap(), Kdf::Argon2id { iterations: 3, memory_mib: 64, parallelism: 4 });
    assert_eq!(t.salt(), Some("a@b.c"));
    let bare: TokenResponse = serde_json::from_str(r#"{"access_token":"tok"}"#).unwrap();
    assert!(bare.kdf().is_none() && bare.salt().is_none(), "then prelogin and the profile email are used");
    let greedy: TokenResponse = serde_json::from_str(r#"{"access_token":"t","Kdf":0,"KdfIterations":100000000}"#).unwrap();
    assert!(greedy.kdf().unwrap().is_err());
}

#[test]
fn the_list_holds_usable_logins_only_with_names_in_order() {
    let sync: Sync = serde_json::from_str(SYNC).unwrap();
    let list = list_entries(&keys(&sync).unwrap(), &sync.ciphers);
    let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
    // No trash, no note, no login without a password, no bad id, and the
    // item that does not open is skipped.
    assert_eq!(names, ["Alpha db", "Team box", "web server"]);
    let web = &list[2];
    assert_eq!(web.id, "c624a7fa-4c01-444f-881a-63eb425055bc");
    assert_eq!(web.username.as_deref(), Some("root"));
    assert_eq!(web.uri.as_deref(), Some("ssh://web.example.com"), "the first URI that is set");
    assert_eq!(web.folder_id.as_deref(), Some("edee28be-3902-4169-becf-06497060e37a"));
}

#[test]
fn passwords_open_with_the_user_item_and_organization_keys() {
    let sync: Sync = serde_json::from_str(SYNC).unwrap();
    let keys = keys(&sync).unwrap();
    assert_eq!(keys.password(cipher(&sync, "c624a7fa-4c01-444f-881a-63eb425055bc")).unwrap().as_str(), "S3cret pass! ");
    assert_eq!(keys.password(cipher(&sync, "11111111-2222-4333-8444-555555555555")).unwrap().as_str(), "item-key secret");
    assert_eq!(keys.password(cipher(&sync, "22222222-2222-4333-8444-555555555555")).unwrap().as_str(), "org secret");
    for refused in ["33333333-2222-4333-8444-555555555555", "44444444-2222-4333-8444-555555555555", "55555555-2222-4333-8444-555555555555"] {
        assert!(keys.password(cipher(&sync, refused)).is_err(), "{refused}");
    }
}

#[test]
fn a_wrong_master_password_is_a_wrong_passphrase() {
    let sync: Sync = serde_json::from_str(SYNC).unwrap();
    let mk = Kdf::from_server(0, 5000, None, None).unwrap().master_key("wrong", &sync.profile.email).unwrap();
    let err = Keys::open(&mk, &sync.profile, false).err().unwrap();
    assert!(matches!(&err, Failure::WrongPassphrase(m) if m.contains("master password")), "{err:?}");
}

#[test]
fn organization_items_need_the_organization_keys() {
    let sync: Sync = serde_json::from_str(SYNC).unwrap();
    let mk = Kdf::from_server(0, 5000, None, None).unwrap().master_key(PASSWORD, &sync.profile.email).unwrap();
    let personal_only = Keys::open(&mk, &sync.profile, false).unwrap();
    assert!(personal_only.password(cipher(&sync, "22222222-2222-4333-8444-555555555555")).is_err());
}

#[test]
fn it_counts_as_configured_only_with_everything_a_login_needs() {
    assert!(Bitwarden::new(cfg(PassphraseMode::Ask), secrets(None), true).configured());
    assert!(Bitwarden::new(cfg(PassphraseMode::Stored), secrets(Some("m")), true).configured());
    assert!(!Bitwarden::new(cfg(PassphraseMode::Stored), secrets(None), true).configured());
    let mut no_key = secrets(Some("m"));
    no_key.client_secret = None;
    assert!(!Bitwarden::new(cfg(PassphraseMode::Stored), no_key, true).configured());
    let mut no_server = cfg(PassphraseMode::Ask);
    no_server.server_url.clear();
    assert!(!Bitwarden::new(no_server, secrets(None), true).configured());
}

#[tokio::test]
async fn the_status_needs_no_tool_and_names_the_server() {
    let p = Bitwarden::new(cfg(PassphraseMode::Ask), secrets(None), false);
    let s = p.status().await;
    assert!(s.available && s.configured && !s.enabled);
    assert_eq!(s.id, "bitwarden");
    assert_eq!(s.detail.as_deref(), Some("Built-in client, server vault.example.com"));
    assert_eq!(p.passphrase_prompt(), Some(300));
    assert_eq!(p.server_host().as_deref(), Some("vault.example.com"));
    assert_eq!(Bitwarden::new(cfg(PassphraseMode::Stored), secrets(Some("m")), true).passphrase_prompt(), None);
}

#[tokio::test]
async fn a_bad_id_is_refused_before_any_request() {
    let mut c = cfg(PassphraseMode::Stored);
    c.server_url = "https://unreachable.invalid".into();
    let err = Bitwarden::new(c, secrets(Some("m")), true).resolve("--raw", None).await.unwrap_err();
    assert!(err.into_message().contains("not a Bitwarden item id"));
}

/// Talks to a real Bitwarden or Vaultwarden server. Ignored by default. Set
/// `REACH_BW_LIVE` to a JSON file with `server`, `client_id`,
/// `client_secret`, `master` and `web` (the id of a login item whose
/// password is `S3cret pass! `).
#[tokio::test]
#[ignore]
async fn live_list_and_resolve() {
    // As the app does at start (lib.rs): rustls needs a provider chosen.
    #[expect(deprecated, reason = "the provider the app installs")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let seed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(std::env::var("REACH_BW_LIVE").expect("REACH_BW_LIVE")).unwrap()).unwrap();
    let field = |k: &str| seed[k].as_str().unwrap().to_string();
    let mut c = cfg(PassphraseMode::Stored);
    c.server_url = field("server");
    c.client_id = field("client_id");
    let live = |master: &str| BitwardenSecrets {
        client_secret: Some(Zeroizing::new(field("client_secret"))),
        master_password: Some(Zeroizing::new(master.into())),
    };

    let p = Bitwarden::new(c.clone(), live(&field("master")), true);
    let list = p.list(None).await.unwrap();
    let web = list.iter().find(|e| e.id == field("web")).expect("web item listed");
    assert_eq!(web.username.as_deref(), Some("root"));
    assert!(list.iter().all(|e| e.name != "A note" && e.name != "No password"), "{list:?}");
    assert_eq!(p.resolve(&field("web"), None).await.unwrap().as_str(), "S3cret pass! ");

    let missing = p.resolve("00000000-0000-4000-8000-000000000000", None).await.unwrap_err();
    assert!(matches!(&missing, Failure::Other(m) if m.contains("entry not found")), "{missing:?}");

    let err = Bitwarden::new(c.clone(), live("wrong password"), true).list(None).await.unwrap_err();
    assert!(matches!(&err, Failure::WrongPassphrase(_)), "{err:?}");

    // Asked for: the typed password is used, a stored one is not.
    let mut ask = c.clone();
    ask.password_mode = PassphraseMode::Ask;
    let typed = Passphrase::new(field("master")).unwrap();
    let asking = Bitwarden::new(ask, live("not used"), true);
    assert_eq!(asking.resolve(&field("web"), Some(&typed)).await.unwrap().as_str(), "S3cret pass! ");
    assert!(asking.resolve(&field("web"), None).await.is_err(), "nothing typed, nothing stored is used");

    let mut bad_key = live(&field("master"));
    bad_key.client_secret = Some(Zeroizing::new("WrongSecret0123".into()));
    let err = Bitwarden::new(c, bad_key, true).list(None).await.unwrap_err();
    assert!(matches!(&err, Failure::Other(m) if m.contains("API key")), "{err:?}");
}
