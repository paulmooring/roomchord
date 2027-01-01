//! S7 same-process canary with separately owned media and application listeners.
use axum::{Router, routing::get};
use moq_relay::{Config, Relay};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    moq_tokio::crypto::install_default();
    let relay = Relay::load(Config::load()?).await?;
    let trigger = relay.shutdown_trigger().clone();
    let web = relay.web().routes().route("/echo", get(|| async { "ok" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:4451").await?;
    let canary = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/health", get(|| async { "ok" })),
        )
        .await
    });
    // SIGUSR1 tests stopping only the relay; SIGTERM remains owned by upstream.
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())?;
    let signal = tokio::spawn(async move {
        stop.recv().await;
        trigger.start();
    });
    let result = relay.with_web(web).run().await;
    println!("relay task returned: {result:?}; canary retained for 2 seconds");
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    canary.abort();
    signal.abort();
    result
}
