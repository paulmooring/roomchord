#![forbid(unsafe_code)]
use serde_json::{Value, json};
use squelch_desktop::controller::{Command, Controller};
use tauri::{Emitter, Manager, State};
use tokio::sync::{mpsc, oneshot};

struct ControllerHandle(mpsc::Sender<Command>);

async fn dispatch(handle: &ControllerHandle, cmd: Value) -> Result<Value, String> {
    let (reply, receive) = oneshot::channel();
    handle
        .0
        .send(Command { cmd, reply })
        .await
        .map_err(|_| "Controller stopped".to_owned())?;
    receive.await.map_err(|_| "Controller stopped".to_owned())?
}

#[tauri::command]
async fn core_command(state: State<'_, ControllerHandle>, cmd: Value) -> Result<Value, String> {
    dispatch(&state, cmd).await
}

#[tauri::command]
async fn get_bootstrap_state(state: State<'_, ControllerHandle>) -> Result<Value, String> {
    dispatch(&state, json!({"type": "bootstrap"})).await
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let controller = Controller::new()?;
            let (sender, receiver) = mpsc::channel(64);
            app.manage(ControllerHandle(sender));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(controller.run(receiver, move |event, payload| {
                let _ = handle.emit(event, payload);
            }));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![core_command, get_bootstrap_state])
        .run(tauri::generate_context!())
        .expect("failed to run Squelch");
}
