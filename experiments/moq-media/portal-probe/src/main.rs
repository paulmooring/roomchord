use anyhow::{Context, Result, ensure};
use ashpd::desktop::{
    PersistMode,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use futures_util::StreamExt;
use std::{
    os::fd::AsRawFd,
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main]
async fn main() -> Result<()> {
    let mode = std::env::args()
        .nth(1)
        .context("monitor, window, cancel or live")?;
    ensure!(
        matches!(mode.as_str(), "monitor" | "window" | "cancel" | "live"),
        "invalid mode"
    );
    let mut args = std::env::args().skip(2);
    if let Some(flag) = args.next() {
        ensure!(flag == "--app-id", "expected --app-id");
        let app_id: ashpd::AppID = args.next().context("missing app ID")?.parse()?;
        ensure!(args.next().is_none(), "unexpected arguments");
        ashpd::register_host_app(app_id.clone()).await?;
        println!("registered host app_id={app_id}");
    }
    let proxy = Screencast::new().await?;
    println!("portal version={} mode={mode}", proxy.version());
    let session = proxy.create_session(Default::default()).await?;
    let mut closed_signal = Box::pin(session.receive_closed().await?);
    let result = async {
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_sources(if mode == "window" {
                        SourceType::WINDOW
                    } else {
                        SourceType::MONITOR
                    })
                    .set_multiple(false)
                    .set_cursor_mode(CursorMode::HIDDEN)
                    .set_persist_mode(PersistMode::DoNot),
            )
            .await?
            .response()?;
        println!("waiting for KDE picker (180 seconds)");
        let request = tokio::time::timeout(
            Duration::from_secs(180),
            proxy.start(&session, None, Default::default()),
        )
        .await??;
        let response = match request.response() {
            Ok(response) => response,
            Err(error) => {
                println!("portal response: {error:?}: {error}; no stream opened");
                ensure!(
                    mode == "cancel"
                        && matches!(
                            error,
                            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)
                        ),
                    "unexpected portal response"
                );
                return Ok(());
            }
        };
        if mode == "cancel" {
            println!(
                "portal response: Success (0), {} stream(s); remote not opened",
                response.streams().len()
            );
            anyhow::bail!("unexpected grant during cancel probe");
        }
        ensure!(response.streams().len() == 1, "expected one stream");
        let stream = &response.streams()[0];
        let node = stream.pipe_wire_node_id();
        println!(
            "grant node={node} size={:?} source={:?} position={:?}",
            stream.size(),
            stream.source_type(),
            stream.position()
        );
        let remote = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await?;
        let fd = remote.as_raw_fd();
        println!("opened consent-scoped PipeWire remote fd={fd}");
        let mut command = tokio::process::Command::new("/usr/bin/python3");
        command
            .arg(if mode == "live" {
                concat!(env!("CARGO_MANIFEST_DIR"), "/live.py")
            } else {
                concat!(env!("CARGO_MANIFEST_DIR"), "/capture.py")
            })
            .arg(fd.to_string())
            .arg(node.to_string())
            .kill_on_drop(true);
        // Preserve only the consent-scoped fd in the capture subprocess.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let status = if mode == "live" {
            let mut child = command.stdout(Stdio::piped()).spawn()?;
            let seconds: u64 = std::env::var("F2B_SECONDS")?.parse()?;
            let stdout = child.stdout.take().context("capture stdout")?;
            let (ready_tx, mut ready_rx) = tokio::sync::oneshot::channel();
            let forwarding = tokio::spawn(async move {
                let mut ready = Some(ready_tx);
                let mut lines = BufReader::new(stdout).lines();
                while let Some(line) = lines.next_line().await? {
                    if line.contains("\"kind\":\"stats\"")
                        && let Some(tx) = ready.take()
                    {
                        let _ = tx.send(());
                    }
                    println!("{line}");
                }
                Ok::<_, std::io::Error>(())
            });
            let deadline = tokio::time::sleep(Duration::from_secs(20));
            tokio::pin!(deadline);
            let mut published = false;
            let status = loop {
                tokio::select! {
                    biased;
                    Some(_) = closed_signal.next() => {
                        println!("portal user-revoke monotonic_ns={} epoch_ms={}", monotonic_ns(), epoch_ms());
                        break tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
                    }
                    status = child.wait() => {
                        if let Ok(Some(_)) = tokio::time::timeout(Duration::from_secs(2), closed_signal.next()).await {
                            println!("portal user-revoke-after-worker-exit monotonic_ns={} epoch_ms={}", monotonic_ns(), epoch_ms());
                        } else {
                            println!("capture-worker exited before portal notification");
                        }
                        break status?;
                    }
                    Ok(()) = &mut ready_rx, if !published => {
                        published = true;
                        deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(seconds));
                    }
                    _ = &mut deadline => {
                        println!("portal client-close monotonic_ns={} epoch_ms={}", monotonic_ns(), epoch_ms());
                        session.close().await?;
                        break tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
                    }
                }
            };
            forwarding.await??;
            status
        } else {
            command.status().await?
        };
        ensure!(status.success(), "capture exited {status}");
        Ok(())
    }
    .await;
    let closed = session.close().await;
    println!("session close: {closed:?}");
    result?;
    if mode != "live" {
        closed?;
    }
    Ok(())
}

fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("wall clock")
        .as_millis()
}
