use anyhow::{Context, Result};
use moq_media_smoke::native_voice::{Command, Config, run};
use std::io::{BufRead, Write};
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<()> {
    let config: Config =
        serde_json::from_str(&std::env::args().nth(1).context("expected JSON config")?)?;
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str::<Command>(&line) {
                Ok(command) => {
                    if tx.blocking_send(command).is_err() {
                        break;
                    }
                }
                Err(err) => eprintln!("invalid command: {err}"),
            }
        }
    });
    run(config, rx, |status| {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer(&mut out, &status).expect("status JSON");
        writeln!(out).expect("status newline");
    })
    .await
}
