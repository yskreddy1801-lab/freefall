#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Mutex;
use std::time::Duration;

use freefall_client_core::fakes;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, Mode, Say, SessionCreated, TaskUpdated, encode, ev};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_windows::desktop_session::{CaptureDecision, DesktopSession, DesktopState};
use freefall_windows::desktop_worker::DesktopWorker;
use serde::Serialize;
use tauri::State;

struct Preview {
    worker: Option<DesktopWorker>,
    phase: &'static str,
    message: String,
    replies: Vec<String>,
    busy: bool,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            worker: None,
            phase: "idle",
            message: "Start a simulated session.".into(),
            replies: Vec::new(),
            busy: false,
        }
    }
}

#[derive(Serialize)]
struct Snapshot {
    phase: &'static str,
    message: String,
    replies: Vec<String>,
    busy: bool,
}

// Only a simulated brain. No OS capture, input injection, network, model,
// microphone, provider credential or interpreter launch is reachable here.
fn fake_brain(mut peer: MemTransport) {
    let mut id = 0;
    let mut established = false;
    loop {
        match peer.recv(Duration::from_millis(200)) {
            Ok(Some(Incoming::Text(raw))) => {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else { break };
                match value["type"].as_str() {
                    Some("session.create") if !established => {
                        established = true;
                        id += 1;
                        let created = SessionCreated {
                            session: "preview".into(),
                            brain: "freefall-preview".into(),
                            provider: Some("simulated".into()),
                            decider: None,
                        };
                        if peer.send_text(encode(ev::SESSION_CREATED, Some("preview"), 0.0, id, &created)).is_err() {
                            break;
                        }
                    }
                    Some("input.text.append") if established => {
                        id += 1;
                        let say = Say {
                            text: "Preview received your request. No real screen was read and no action was executed.".into(),
                        };
                        if peer.send_text(encode(ev::SAY, Some("preview"), 0.0, id, &say)).is_err() {
                            break;
                        }
                        id += 1;
                        let task = TaskUpdated {
                            task_id: serde_json::json!(id),
                            state: "done".into(),
                            title: "Simulated request".into(),
                        };
                        if peer.send_text(encode(ev::TASK_UPDATED, Some("preview"), 0.0, id, &task)).is_err() {
                            break;
                        }
                    }
                    Some("computer.input.nack") => break,
                    _ => {}
                }
            }
            Ok(Some(Incoming::Closed)) | Err(_) => break,
            _ => {}
        }
    }
}

fn open_preview() -> Result<DesktopWorker, String> {
    let (transport, peer) = mem_pair();
    // The peer exits when the worker drops its end, including factory failure.
    std::thread::Builder::new()
        .name("freefall-preview-peer".into())
        .spawn(move || fake_brain(peer))
        .map_err(|_| "could not start simulated peer")?;
    DesktopWorker::spawn(move || {
        let (backends, _) = fakes::backends(None);
        DesktopSession::start(
            transport,
            backends,
            Mode::DryRun,
            CaptureScope::FullScreen { display: 1 },
            CaptureDecision::Approved,
            Box::new(Vec::new),
        )
    })
}

#[tauri::command]
fn start_preview(state: State<'_, Mutex<Preview>>, acknowledged: bool) -> Result<(), String> {
    if !acknowledged {
        return Err("acknowledge the simulated preview first".into());
    }
    let mut p = state.lock().map_err(|_| "preview state unavailable")?;
    if p.worker.is_some() {
        return Err("close the existing session first".into());
    }
    let worker = open_preview()?;
    *p = Preview {
        worker: Some(worker),
        phase: "starting",
        message: "Opening the simulated session.".into(),
        replies: Vec::new(),
        busy: false,
    };
    Ok(())
}

#[tauri::command]
fn submit_preview(state: State<'_, Mutex<Preview>>, text: String) -> Result<(), String> {
    let mut p = state.lock().map_err(|_| "preview state unavailable")?;
    if p.phase != "ready" || p.busy {
        return Err("preview is not ready for another request".into());
    }
    p.worker.as_ref().ok_or("no preview")?.submit_text(text)?;
    p.busy = true;
    p.message = "Waiting for the simulated response.".into();
    Ok(())
}

#[tauri::command]
fn stop_preview(state: State<'_, Mutex<Preview>>) -> Result<(), String> {
    let mut p = state.lock().map_err(|_| "preview state unavailable")?;
    if let Some(worker) = p.worker.as_ref() {
        worker.request_stop();
        p.phase = "stopping";
        p.message = "Closing the simulated session.".into();
        p.busy = false;
    }
    Ok(())
}

fn advance(p: &mut Preview) {
    let Some(worker) = p.worker.as_mut() else { return };
    for _ in 0..32 {
        let Ok(Some(update)) = worker.try_update() else { break };
        if update.state == DesktopState::Stopped {
            p.phase = "stopping";
            p.message = "Session closing.".into();
        } else if update.frame_available && p.phase == "starting" {
            p.phase = "ready";
            p.message = "Simulated session ready. No real capture.".into();
        }
        if p.phase != "stopping" {
            match update.event {
                Some(BrainEvent::Say(say)) => {
                    if p.replies.len() == 20 {
                        p.replies.remove(0);
                    }
                    p.replies.push(say.text.chars().take(4096).collect());
                }
                Some(BrainEvent::TaskUpdated(task)) if task.state == "done" || task.state == "stopped" => {
                    p.busy = false;
                    p.message = "Simulated request completed.".into();
                }
                _ => {}
            }
        }
    }
    if let Some(result) = worker.try_finish() {
        p.worker = None;
        p.busy = false;
        p.phase = if result.is_ok() { "idle" } else { "faulted" };
        p.message = if result.is_ok() { "Preview closed." } else { "Preview worker failed. Start a new session." }.into();
    }
}

#[tauri::command]
fn poll_preview(state: State<'_, Mutex<Preview>>) -> Result<Snapshot, String> {
    let mut p = state.lock().map_err(|_| "preview state unavailable")?;
    advance(&mut p);
    Ok(Snapshot {
        phase: p.phase,
        message: p.message.clone(),
        replies: p.replies.clone(),
        busy: p.busy,
    })
}

fn main() {
    tauri::Builder::default()
        .manage(Mutex::new(Preview::default()))
        .invoke_handler(tauri::generate_handler![start_preview, submit_preview, poll_preview, stop_preview])
        .run(tauri::generate_context!())
        .expect("run Freefall preview");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn simulated_worker_accepts_request_and_closes() {
        let mut p = Preview {
            worker: Some(open_preview().unwrap()),
            phase: "starting",
            ..Preview::default()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while p.phase == "starting" {
            advance(&mut p);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(p.phase, "ready");
        // The worker publishes the frame before marking its request queue ready.
        loop {
            if p.worker.as_ref().unwrap().submit_text("hello".into()).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        p.busy = true;
        while p.busy {
            advance(&mut p);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(p.replies.len(), 1);
        p.worker.as_ref().unwrap().request_stop();
        p.phase = "stopping";
        while p.worker.is_some() {
            advance(&mut p);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(p.phase, "idle");
    }
}
