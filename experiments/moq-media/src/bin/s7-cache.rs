//! Deterministic bounded groups for relay cache-byte and expiry diagnostics.
use anyhow::{Context, Result};
use bytes::Bytes;
use moq_net::{Timescale, Timestamp, frame::Frame, track};
use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let origin = moq_tokio::origin::spawn();
    let route = origin.route("spike/cache", Default::default())?;
    let track = route
        .broadcast()
        .create_track(
            "data",
            track::Info::default()
                .with_timescale(Timescale::MILLI)
                .with_max_age(Duration::from_secs(2)),
        )
        .context("fixture track already exists")?;
    let mut tls = moq_tokio::connect::Config::default();
    tls.tls.root = vec!["certs/localhost.pem".into()];
    tls.tls.system_roots = Some(false);
    tls.websocket.enabled = Some(false);
    let connection = tls
        .init(Default::default())?
        .with_publisher(&origin)
        .with_reconnect(false)
        .connect("https://127.0.0.1:4443".parse::<url::Url>()?)
        .await?;
    println!("joined");
    // Each line requests one 4 MiB group. No codec or media framing is involved.
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut sequence = 0;
    while rx.recv().await.is_some() {
        let payload = Bytes::from(vec![sequence as u8; 1024 * 1024]);
        let timestamp = sequence * 250;
        let mut group = track.append_group(Frame::new(
            Timestamp::from_millis(timestamp)?,
            payload.clone(),
        ))?;
        for offset in 1..4 {
            group.write_frame(Frame::new(
                Timestamp::from_millis(timestamp + offset)?,
                payload.clone(),
            ))?;
        }
        group.finish()?;
        println!("{sequence}");
        sequence += 1;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), connection.close()).await;
    Ok(())
}
