use anyhow::{Context, Result, ensure};
use ashpd::desktop::{
    PersistMode,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use std::{os::fd::AsRawFd, time::Duration};

#[tokio::main]
async fn main() -> Result<()> {
    let mode = std::env::args()
        .nth(1)
        .context("monitor, window or cancel")?;
    ensure!(
        matches!(mode.as_str(), "monitor" | "window" | "cancel"),
        "invalid mode"
    );
    let proxy = Screencast::new().await?;
    println!("portal version={} mode={mode}", proxy.version());
    let session = proxy.create_session(Default::default()).await?;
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
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/capture.py"))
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
        let status = command.status().await?;
        ensure!(status.success(), "capture exited {status}");
        Ok(())
    }
    .await;
    let closed = session.close().await;
    println!("session close: {closed:?}");
    result?;
    closed?;
    Ok(())
}
