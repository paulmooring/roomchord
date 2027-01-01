#![cfg(target_os = "macos")]

use anyhow::{Context, Result, ensure};
use roomchord_desktop::keyring::{SecretServiceStore, TokenStore};

#[test]
#[ignore = "uses the login Keychain and may prompt"]
fn keychain_probe() -> Result<()> {
    let mut store = SecretServiceStore;
    let account = "https://keychain-probe.invalid";
    let token = "disposable-keychain-probe-token";
    let result = (|| -> Result<()> {
        store.set(account, token).context("FAIL set")?;
        println!("PASS set");
        ensure!(
            store.get(account).context("FAIL get")?.as_deref() == Some(token),
            "FAIL round-trip"
        );
        println!("PASS get round-trip");
        Ok(())
    })();
    let deletion = store.delete(account).context("FAIL delete");
    if deletion.is_ok() {
        println!("PASS delete");
    }
    let absent = store
        .get(account)
        .context("FAIL get after delete")
        .and_then(|value| {
            ensure!(value.is_none(), "FAIL item still present");
            println!("PASS get=None");
            Ok(())
        });
    result.and(deletion).and(absent)
}

#[tokio::test]
#[ignore = "requires a disposable HTTPS instance and native login token"]
async fn live_transport_probe() -> Result<()> {
    use chat_core::BrowserClient;
    use client_transport::{fallback::FallbackTransport, session::TransportSession};
    use serde_json::{Value, value::RawValue};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    let uri = std::env::var("ROOMCHORD_PROBE_URL")?.parse()?;
    let token = std::env::var("ROOMCHORD_PROBE_TOKEN")?;
    let mut transport = FallbackTransport::new();
    let mut session =
        tokio::time::timeout(Duration::from_secs(15), transport.establish(&uri, &token))
            .await
            .context("connect timeout")??;
    let kind = match &session {
        TransportSession::WebTransport(_) => "WebTransport",
        TransportSession::WebSocket(_) => "WebSocket",
    };
    println!("PASS establish: {kind}");

    // Establish already sends hello; BrowserClient receives the cached welcome.
    let mut client = BrowserClient::new();
    let started = Instant::now();
    let body = "disposable macOS S2 live transport probe";
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let mut sent = false;
        loop {
            let frame = session.recv_json().await?;
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64() * 1000.0;
            let outbound = client.receive(&frame.to_string(), elapsed, wall);
            ensure!(!client.take_reconnect(), "core requested reconnect");
            ensure!(!client.take_session_lost(), "core lost session");
            let view: Value = serde_json::from_str(&client.view())?;
            let mut frames: Vec<Box<RawValue>> = serde_json::from_str(&outbound)?;
            if !sent && view["synchronized"] == true {
                println!("PASS synchronized snapshot");
                let message = client
                    .send(body.into(), elapsed, wall)
                    .context("no writable conversation")?;
                frames.push(serde_json::from_str(&message)?);
                sent = true;
            }
            for frame in frames {
                let encoded = frame.get();
                if client.can_hand_off(encoded, elapsed, wall) {
                    client.handed_off(encoded, elapsed, wall);
                    session.send_json(&serde_json::from_str(encoded)?).await?;
                }
            }
            if sent
                && view["active_conversation"]["messages"]
                    .as_array()
                    .is_some_and(|messages| messages.iter().any(|message| message["body"] == body))
            {
                println!("PASS sent message received by BrowserClient");
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("round-trip timeout");
    let close = tokio::time::timeout(Duration::from_secs(3), session.close()).await;
    result??;
    close??;
    Ok(())
}
