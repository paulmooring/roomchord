use moq_media_smoke::native_voice::{Command, Config, Status, run};
use std::sync::{Arc, Mutex};
use tauri::{State, webview::PageLoadEvent};
use tokio::sync::mpsc;

#[derive(Default)]
struct Runner {
    command: Option<mpsc::Sender<Command>>,
    status: Option<Status>,
    error: Option<String>,
    calls: u64,
    statuses: u64,
}
type Shared = Arc<Mutex<Runner>>;
type VoiceMetadata = (String, String, u8, bool, u64);
type StatusReply = (bool, Option<String>, u64, Option<VoiceMetadata>);

#[tauri::command]
fn start(config: Config, state: State<'_, Shared>) -> Result<(), String> {
    let mut runner = state.lock().unwrap();
    runner.calls += 1;
    if smoke_enabled() {
        println!("ipc start {:?}", config);
    }
    if runner.command.is_some() {
        return Err("already running".into());
    }
    let (tx, rx) = mpsc::channel(16);
    runner.command = Some(tx);
    runner.status = None;
    runner.error = None;
    let shared = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let result = run(config, rx, |status| {
            shared.lock().unwrap().status = Some(status)
        })
        .await;
        let mut runner = shared.lock().unwrap();
        runner.command = None;
        runner.error = result.err().map(|e| e.to_string());
    });
    Ok(())
}
#[tauri::command]
fn select(source: u8, state: State<'_, Shared>) -> Result<(), String> {
    let mut runner = state.lock().unwrap();
    runner.calls += 1;
    if smoke_enabled() {
        println!("ipc select {source}");
    }
    if source > 1 {
        return Err("invalid source".into());
    }
    runner
        .command
        .as_ref()
        .ok_or("not running")?
        .try_send(Command::Select { source })
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn stop(state: State<'_, Shared>) -> Result<(), String> {
    let mut runner = state.lock().unwrap();
    runner.calls += 1;
    if smoke_enabled() {
        println!("ipc stop");
    }
    runner
        .command
        .as_ref()
        .ok_or("not running")?
        .try_send(Command::Stop)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn status(state: State<'_, Shared>) -> StatusReply {
    let mut runner = state.lock().unwrap();
    runner.calls += 1;
    runner.statuses += 1;
    let status = runner.status.as_ref().map(|s| {
        (
            s.transport.clone(),
            s.protocol.clone(),
            s.source,
            s.gate,
            s.received_bytes,
        )
    });
    if smoke_enabled() {
        println!(
            "ipc status time={} calls={} statuses={} running={} value={status:?} error={:?}",
            moq_media_smoke::native_voice::epoch_ms(),
            runner.calls,
            runner.statuses,
            runner.command.is_some(),
            runner.error
        );
    }
    (
        runner.command.is_some(),
        runner.error.clone(),
        runner.calls,
        status,
    )
}
fn smoke_enabled() -> bool {
    std::env::var_os("MOQ_VOICE_SMOKE").is_some()
}
fn main() {
    tauri::Builder::default()
        .manage(Shared::default())
        .invoke_handler(tauri::generate_handler![start, select, stop, status])
        .on_page_load(|webview, payload| {
            if smoke_enabled() && payload.event() == PageLoadEvent::Finished {
                webview
                    .eval("window.runSmoke()")
                    .expect("start smoke through webview");
            }
        })
        .run(tauri::generate_context!())
        .expect("Tauri harness");
}
