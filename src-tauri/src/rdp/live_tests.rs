//! Against a real Windows server with Network Level Authentication. Run with
//! `REACH_RDP_TEST=host:port REACH_RDP_USER=user REACH_RDP_PASSWORD=password
//! cargo test --lib live_rdp -- --ignored --nocapture`.

use super::*;

/// Log in with Reach's own settings and wait for the desktop.
async fn login(password: &str) -> Result<(), String> {
    let addr = std::env::var("REACH_RDP_TEST").expect("set REACH_RDP_TEST");
    let (host, port) = addr.rsplit_once(':').unwrap();
    let params = RdpConnectParams {
        id: "live".into(),
        host: host.into(),
        port: port.parse().unwrap(),
        username: std::env::var("REACH_RDP_USER").expect("set REACH_RDP_USER"),
        password: password.into(),
        password_ref: None,
        domain: String::new(),
        share_path: None,
        share_clipboard: None,
        graphics_pipeline: false,
        width: 1024,
        height: 768,
    };
    // The test server signs its own certificate, and who it is is not under
    // test here.
    let config = build_config(&params, Arc::new(|_: &[u8], _: &str, _: &str| true))?;
    let (tx, mut rx) = output_channel(16);
    let client = RdpClient::new(config, tx).with_desktop_updates();
    let events = async {
        while let Some(event) = rx.recv().await {
            match event {
                RdpOutputEvent::Connected => println!("connected"),
                RdpOutputEvent::LoginComplete => return Ok(()),
                RdpOutputEvent::ConnectionFailure(e) => return Err(format!("{e:?}")),
                RdpOutputEvent::Terminated(r) => return Err(format!("terminated: {r:?}")),
                _ => {}
            }
        }
        Err("ended without a login".into())
    };
    // The events come first: the client may end right after its last one.
    let session = async {
        client.run().await;
        std::future::pending::<Result<(), String>>().await
    };
    tokio::time::timeout(Duration::from_secs(120), async {
        tokio::select! { biased; r = events => r, r = session => r }
    })
    .await
    .unwrap_or_else(|_| Err("no answer in 120 s".into()))
}

#[tokio::test]
#[ignore = "needs a Windows server with Remote Desktop"]
async fn live_rdp_login() {
    // As the app does at start (lib.rs): rustls needs a provider chosen.
    #[expect(deprecated, reason = "the provider the app installs")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let password = std::env::var("REACH_RDP_PASSWORD").expect("set REACH_RDP_PASSWORD");
    login(&password).await.unwrap();
    let refused = login("not the password").await.unwrap_err();
    println!("wrong password: {refused}");
    assert!(!refused.contains("no answer"), "{refused}");
}
