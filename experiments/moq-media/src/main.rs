use anyhow::{Context, Result, ensure};
use std::{future::IntoFuture, time::Duration};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        args.len() == 3,
        "usage: moq-media-smoke <wt|wss> <trust-pem>"
    );
    let (url, websocket) = match args[1].as_str() {
        "wt" => ("https://127.0.0.1:4443/spike", false),
        "wss" => ("wss://127.0.0.1:4443/spike", true),
        _ => anyhow::bail!("expected wt or wss"),
    };
    let mut config = moq_tokio::connect::Config::default();
    config.tls.root = vec![args[2].clone().into()];
    config.tls.system_roots = Some(false);
    config.timeout = Some("6s".parse()?);

    config.websocket.enabled = Some(websocket);
    let client = config.init(Default::default())?.with_reconnect(false);
    let url = url.parse::<url::Url>()?;
    let connection =
        tokio::time::timeout(Duration::from_secs(8), client.connect(url).into_future())
            .await
            .context("handshake deadline elapsed")??;
    let version: moq_net::Version = connection.version().context("missing negotiated version")?;
    let transport = connection
        .transport()
        .context("missing negotiated transport")?;
    println!("PASS native transport={transport:?} protocol={version}");
    tokio::time::timeout(Duration::from_secs(1), connection.close()).await??;
    Ok(())
}
