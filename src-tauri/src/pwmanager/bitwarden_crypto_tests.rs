//! The vectors below come from Node's own crypto (PBKDF2, HKDF-Expand,
//! Argon2id, AES-256-CBC, HMAC-SHA256, RSA-OAEP), not from this module, so
//! each test checks Reach against a second implementation.

use super::*;

const PBKDF2_MASTER_KEY: &str = "4d5968fdbf1caaf0e98021383c75574b7b76a4d2f454bd5dbec8c9ccd2114b0e";
const STRETCHED_ENC: &str = "e41db07b2a33856a197e915c7b6d73898443b44db465c575265727ac3b9e0de1";
const STRETCHED_MAC: &str = "3d308314dc650db56e14abb3379b57bdffb50548235b56ace9a42e18790dacf6";
const ARGON2_MASTER_KEY: &str = "ca1f7759d368c37f88d72e23b6fe18f74e1eb303a05e41200808f32c673ba191";
const USER_KEY_ENC: &str = "2.BwcHBwcHBwcHBwcHBwcHBw==|qQHDbOGc/JzD99NhPU4b9GnJFCgMxe7rjud0vIW51qhcLUeKSeOFLtez4FM6wTDu0xLNvnVmM1BO3fu7e23KmWV00E0RoZRpSBnPJx4dUaI=|XcI8eGBsrRiM0AsskC4EFA1qTTlD0oK3XI00FD4UoEQ=";
const TEXT: &str = "2.BwcHBwcHBwcHBwcHBwcHBw==|w2x40A8pVwt2l2YlSA++Tu1YYIQMNIOJJGDbg3LzPZs=|L/8PrbtQvcVtW3+1GYiZxtOvurRKNl4eFHB5jPUzdZU=";
const PRIVATE_KEY: &str = "2.BwcHBwcHBwcHBwcHBwcHBw==|anmtuYGEpMrJeqx2qCi5XDyyw3JpOuv1nzMYQ9qrlW5pecofoVht0C9zss4Hbor8lyVDFMJ3ckF6XIDfGlfc+ODTCVtWP3Ttq428ZNJY6cc+OV4rEjD7ZFWKx3A+fYXZwVsJF2LrZP9BChgC/oKtG7h06m77h7wPEIqewIdieTco1hqowP86nJmsVKcWmOVE9PU4srBEmTtjJwPLMGJxQiZkgFFy0vNTN6JKLD2y3Ug2xWnz1515IE/UM0tUR7jjLM+KW1IabYhnkf0IdoTPpR1kYXSvMEAgcDAvByH/zpfwB098Bqu0Fd97cuargwyUZbOrPj6f/nwBPO9buDJO27nathrDcAoBjOkPTOG1gXhRIx64N6kbrgsFIVux1PLikL/p+4eBg1Zez3+tEjQXBeXPmo0R9RDVed9CO6EmfD2IQSGVF9nLsS7D5pBm7vH4HKH27oSJPvoFQ6ThnKEr6pomcNYX8f6WZ7hBUlXoxJxfeDKIPynnZUeEmkSX6Gq92xuo+hxZp2oXBW6uZkJtpblcCEeI2WUsBV3rHDopJ8QM7IPiF6xTCR6jb0vjo0jROBX38RV5ZEAIt2kkVVb0vs6GnxhhIjMScno+SvvB7YwgkI/BC0nf0UAqYpOeHE6wkpDwyBnfZpedoboHDH9AfToui2xjjxcxuKFl/vlYE9Ce4W+y/0kOXGVRc6bRuqL3eWrMZ+9msP+ozYFxHh54I+42J7qzdMZeAGW8dYYuJ6DqVPHHqylYVyB836CfJHepXqTPcSmSqJSLK31hJIdq8gqi/mdie4J6VtwFZhG18l4dQGuu4BIdReCsJNLkvE9G1jv/twqIgngF80u9euQOVoH27NZo9AKsCnZsDu60bw1n4bSKwYq9ndkIXuq98HxFfIFasimA90u+YYM48LTBBa31EcEETIjFcX8w/kT0nmF7rcNDjM3XshfrWzOUoGFPbC0t0tEK5vsR/u3lPMv/d4D/1uOJdwVtvPXAAojkx+1fRPfLqk5vGMCLse8xXlJOsnuzH2q4rGYMUNx1lveatAPQAwsSRA6G5oRKYTGFVPG2hV7aQ2JxDHCE+guYDc36FxOBz0xGTGo1zEgFpyByLqAytOH0gFGUmTCGWAE7VspG2s7rD4nnpF13PG7n2IB10cOK0Zi0Hq8ZWSt7RiEmaoV2cAI1/XSNDg3ysVJPIYYG0mu2IW6hH4Jm4AcE/VSsybb4Y61eDDgKrx2/jelMrVnsAfJZ2gobTEoC/TbDEw1blTY/gOotYvqh6OxaFNIMVZ1cDqI24a0eOvZK+qqcqVqri2reY948bU16LSP39LzHpnPvqWmqdouiJwqPdhRdjKnC1izGsNlFTMUePnQoP5Eg2Xu5jUZp+bDI150VKY5nc5a6Vjha3TwOLVsk3sOcRIGx8XhK2raYVrSIe9PannioElEXKMZ6qEDQsmHPtKdYbJGy+s9Ob4ZbEbE0rwpgwRA+9s8xDx8zkoVyJ19E/quZftld3IfF85z5RwkhvQNPzirMg4PfOJe9wTnHjo1rG794nC8jgCFuWOcjAp9jl54Q89yweeCwxEd4iF91uxmJVwUOiZ0+OkNTZVgDB5oBusaTatyZpfmvJYlVyQTYqLb23IsgR702l1OiP8gbJzg=|Ji5mqCCv0IwAyeJf4zdAZhOE84+NKeDU8MyH4I19EZo=";
const ORG_KEY_3: &str = "3.V6VzyGbSPQPGXlwHGi954Qi4IAsrEDtxVKYT/REPHhIp0fAvQkYXO5SY+mOzXRsUP+MmUB0iPjn0pCBiKpHS6dPmrAnJV2k/k+E0dh8AglIPYas3qBrx9Uq7PSbW7lvp6FI7HbYTeD7Pazm1rBt+H5B68DkwGnusPSpY0s2/g8COlrfXR4CB2XEQRshT3IReDQFVuXlSg/Y3L58RyGvYeP8BootulIoHiJaz5aXQjemq/5BzA+IeWOasFygRbeBgU/v8PryNAimB17RH/kJHVAio5cWVwiOSE88c2vw4k1GWeIsDQDuZW9SuJdwqNmPJOBMstOBMyfhE5+7+gO1RJQ==";
const ORG_KEY_4: &str = "4.knObXPLT8eB92s26IAoIM6ifaEN6aTQz0lzY8OrsDahLQ43WcQLDIl6gHneZ1iVZoSMEcyp3edvw8czgzxsIy743duW4JoDUp3bKg0cPFQXf1V6MLO1dBoEbe4p/XvgYTPejvC1N6q0FaMKUMXhMXNAF3qNfjMaklfpQFwtQsb3OYN1prGx9Qi4INNzSksb39/8vkpbSY0Hxy665T6/gauKiWg197T5xLkEeJe0fGkLXgndj4fUJWMD0WxAuiGmAfwdQOuqDtTtgITzyVewIk/6zay/0WgPtQsj9YmRB4KjG6/Khrqi5HqVZnzKVhDxital4SFX2ZWyV7mSENTtnoA==";
const ORG_TEXT: &str = "2.BwcHBwcHBwcHBwcHBwcHBw==|7sbjExFpglhNmnvJfTVFLA==|zIAlNl508hC2yNdJCiBrsGXkWuXFNa56lD4IkM+u5Tw=";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn user_key() -> SymKey {
    SymKey::from_bytes(&(0u8..64).collect::<Vec<_>>()).unwrap()
}

const PASSWORD: &str = "correct horse battery staple";
/// The salt is trimmed and lower-cased, as the Bitwarden clients do.
const SALT: &str = "Reach-Test@Example.com ";

#[test]
fn the_pbkdf2_master_key_matches_bitwarden() {
    let kdf = Kdf::from_server(0, 5000, None, None).unwrap();
    assert_eq!(kdf.master_key(PASSWORD, SALT).unwrap().to_vec(), unhex(PBKDF2_MASTER_KEY));
}

#[test]
fn the_argon2_master_key_matches_bitwarden() {
    let kdf = Kdf::from_server(1, 2, Some(16), Some(1)).unwrap();
    assert_eq!(kdf.master_key(PASSWORD, SALT).unwrap().to_vec(), unhex(ARGON2_MASTER_KEY));
}

#[test]
fn the_master_key_is_stretched_with_hkdf_expand() {
    let mk: [u8; 32] = unhex(PBKDF2_MASTER_KEY).try_into().unwrap();
    let st = SymKey::stretch(&mk);
    assert_eq!(st.enc.to_vec(), unhex(STRETCHED_ENC));
    assert_eq!(st.mac.to_vec(), unhex(STRETCHED_MAC));
}

#[test]
fn the_key_chain_opens_text() {
    let mk: [u8; 32] = unhex(PBKDF2_MASTER_KEY).try_into().unwrap();
    let uk = SymKey::stretch(&mk).decrypt_key(USER_KEY_ENC).unwrap();
    assert_eq!(uk.enc.to_vec(), (0u8..32).collect::<Vec<_>>());
    assert_eq!(uk.decrypt_string(TEXT).unwrap().as_str(), "S3cret pass! žluťoučký");
}

#[test]
fn a_wrong_master_password_fails_the_mac() {
    let kdf = Kdf::from_server(0, 5000, None, None).unwrap();
    let mk = kdf.master_key("wrong password", SALT).unwrap();
    assert_eq!(SymKey::stretch(&mk).decrypt(USER_KEY_ENC).unwrap_err(), MAC_MISMATCH);
}

#[test]
fn changed_data_is_refused_before_decryption() {
    let (head, tail) = TEXT.split_once('|').unwrap();
    let (data, mac) = tail.split_once('|').unwrap();
    let mut bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
    bytes[0] ^= 1;
    let changed = format!("{head}|{}|{mac}", base64::engine::general_purpose::STANDARD.encode(bytes));
    assert_eq!(user_key().decrypt(&changed).unwrap_err(), MAC_MISMATCH);
}

#[test]
fn organization_keys_open_with_the_private_key() {
    let der = user_key().decrypt(PRIVATE_KEY).unwrap();
    let rsa = rsa_private_key(&der).unwrap();
    for enc in [ORG_KEY_3, ORG_KEY_4] {
        let org = decrypt_org_key(&rsa, enc).unwrap();
        assert_eq!(org.decrypt_string(ORG_TEXT).unwrap().as_str(), "org secret");
    }
    assert!(decrypt_org_key(&rsa, TEXT).is_err(), "an AES value is not an organization key");
}

#[test]
fn only_authenticated_types_are_accepted() {
    let iv = "BwcHBwcHBwcHBwcHBwcHBw==";
    assert!(EncString::parse(&format!("0.{iv}|AAAAAAAAAAAAAAAAAAAAAA==")).unwrap_err().contains("type 0"));
    assert!(EncString::parse("6.AAAA|AAAA").unwrap_err().contains("type 6"));
    assert!(EncString::parse("no type").is_err());
    assert!(EncString::parse("2.AAAA|AAAA").is_err(), "a type 2 value needs its MAC");
    assert!(EncString::parse(&format!("2.{iv}|AAAA|AAAA")).unwrap_err().contains("wrong length"));
    assert!(EncString::parse(&format!("2.{iv}|!!|AAAA")).unwrap_err().contains("base64"));
    let long = format!("2.{}", "A".repeat(MAX_ENC_STRING_CHARS));
    assert!(EncString::parse(&long).unwrap_err().contains("too long"));
    assert!(user_key().decrypt(ORG_KEY_3).is_err(), "an RSA value is not opened with a symmetric key");
}

#[test]
fn a_key_must_have_64_bytes() {
    assert!(SymKey::from_bytes(&[0; 32]).is_err());
    assert!(user_key().decrypt_key(TEXT).is_err());
    assert_eq!(format!("{:?}", user_key()), "SymKey(<redacted>)");
}

#[test]
fn the_server_cannot_ask_for_any_kdf_cost() {
    assert!(Kdf::from_server(0, 600_000, None, None).is_ok());
    assert!(Kdf::from_server(0, 4_999, None, None).is_err());
    assert!(Kdf::from_server(0, u32::MAX, None, None).is_err());
    assert!(Kdf::from_server(1, 3, Some(64), Some(4)).is_ok());
    assert!(Kdf::from_server(1, 3, Some(64 * 1024), Some(4)).is_err(), "64 GiB");
    assert!(Kdf::from_server(1, 3, Some(64), Some(0)).is_err());
    assert!(Kdf::from_server(1, 3, None, Some(4)).is_err());
    assert!(Kdf::from_server(1, 100, Some(64), Some(4)).is_err());
    assert!(Kdf::from_server(7, 1, None, None).is_err());
}
