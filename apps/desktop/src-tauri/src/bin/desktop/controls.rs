#[path = "recording_menu.rs"]
mod recording_menu;
use recording_menu::Action;
use super::{ActivityGate, Database, Recorder};
use localmeet_core::storage::Library;
use localmeet_core::capture::CapturePhase::*;
use std::{process::Command, thread, time::Duration};
use tauri::{
    Manager,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
};

use std::sync::atomic::{AtomicBool, Ordering};
pub static RESETTING: AtomicBool = AtomicBool::new(false);
struct ResetGuard;
impl Drop for ResetGuard {
    fn drop(&mut self) {
        RESETTING.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub async fn reset_audio(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let gate=app.state::<ActivityGate>();
        let _guard=gate.0.try_lock().map_err(|_|"LocalMeet is busy. Try again shortly.")?;
        if app.state::<Recorder>().is_active() {return Err("Finish recording before resetting audio.".into());}
        if RESETTING.swap(true, Ordering::AcqRel){return Err("An audio reset is already running.".into());}
        let _reset=ResetGuard;
        drop(_guard);
        let pid=||Command::new("/usr/bin/pgrep").args(["-x","coreaudiod"]).output().ok().filter(|out|out.status.success()).map(|out|out.stdout);
        let previous=pid();
        let status=Command::new("/usr/bin/osascript").args(["-e",r#"do shell script "/usr/bin/killall -TERM coreaudiod" with administrator privileges"#]).output().map_err(|_|"Unable to start audio reset.")?;
        if !status.status.success(){return Err("Audio reset was cancelled or denied.".into());}
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(250));
            let current=pid();
            if current.is_some() && current!=previous {return Ok(());}
        }
        Err("Could not confirm that macOS audio restarted.".into())
    }).await.map_err(|_|"Audio reset failed.")?
}

#[tauri::command]
pub fn open_audio_capture_settings() -> Result<(), String> {
    Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AudioCapture")
        .spawn()
        .map(|_| ())
        .map_err(|_| "Could not open System Audio Recording settings.".to_string())
}

/// Shows a macOS notification. Text is passed as script arguments, never spliced into the script.
fn notify(title: &str, body: &str) {
    let _ = Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", title, body])
        .spawn();
}

pub fn show_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    let item =
        |id: &str, label: &str, enabled| MenuItem::with_id(app, id, label, enabled, None::<&str>);
    let status = item("rec-status", "LocalMeet · Ready", false)?;
    let start = item(Action::Start.id(), "Start Recording", true)?;
    let pause = item(Action::Pause.id(), "Pause", false)?;
    let resume = item(Action::Resume.id(), "Resume", false)?;
    let stop = item(Action::Stop.id(), "Stop and Save", false)?;
    let show = item("rec-open", "Open LocalMeet", true)?;
    let quit = item("rec-quit", "Quit LocalMeet", true)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&status, &start, &pause, &resume, &stop, &separator, &show, &quit])?;
    let mut pixels = vec![0u8; 36 * 36 * 4];
    for (i, height) in [5usize, 10, 16, 9, 6].into_iter().enumerate() {
        for y in 18 - height..18 + height {
            for x in 2 + i * 7..6 + i * 7 {
                pixels[(y * 36 + x) * 4 + 3] = 255;
            }
        }
    }
    let tray = TrayIconBuilder::new()
        .icon_templated(tauri::image::Image::new_owned(pixels, 36, 36))
        .menu(&menu)
        .tooltip("LocalMeet AI")
        .on_menu_event(|app, event| {
            let id = event.id.as_ref();
            if id == "rec-open" {
                show_window(app);
                return;
            }
            if id == "rec-quit" {
                if app.state::<Recorder>().is_active() {
                    notify("LocalMeet", "Stop the recording before quitting.");
                } else {
                    app.exit(0);
                }
                return;
            }
            if id == Action::Start.id() {
                // Starting cancels other on-device work and launches capture; keep the menu responsive.
                let app = app.clone();
                thread::spawn(move || {
                    let options = super::menu_capture_options(&app);
                    if let Err(message) = super::begin_recording(&app, options) {
                        notify("LocalMeet could not start recording", &message);
                    }
                });
                return;
            }
            let result = recording_menu::dispatch(&app.state::<Recorder>(), id);
            if let Err(message) = result {
                eprintln!("Recording control: {message}");
            }
        })
        .build(app)?;
    let recorder = app.state::<Recorder>().inner().clone();
    let database = app.state::<Database>().0.clone();
    thread::spawn(move || {
        let mut last = None;
        loop {
            let phase = recorder.phase();
            if last != Some(phase) {
                // Announce only a recording that finished while watched, not the status found at launch.
                let finished = last.is_some_and(|before: localmeet_core::capture::CapturePhase| Action::Stop.enabled(before) || before == Finishing);
                last = Some(phase);
                let (label, title) = match phase {
                    Recording => ("Recording", "🔴"),
                    Paused => ("Paused", "Ⅱ"),
                    Pausing => ("Pausing…", "Ⅱ"),
                    Resuming => ("Resuming…", "Ⅱ"),
                    SelectingSource => ("Starting…", "…"),
                    Finishing => ("Saving…", "…"),
                    Saved => ("Saved", ""),
                    Recovered => ("Recovered", ""),
                    Failed => ("Recording failed", "!"),
                    _ => ("Ready", ""),
                };
                let _ = status.set_text(format!("LocalMeet · {label}"));
                let _ = start.set_enabled(Action::Start.enabled(phase));
                let _ = pause.set_enabled(Action::Pause.enabled(phase));
                let _ = resume.set_enabled(Action::Resume.enabled(phase));
                let _ = stop.set_enabled(Action::Stop.enabled(phase));
                let _ = tray.set_title(Some(title));
                let _ = tray.set_tooltip(Some(format!("LocalMeet · {label}")));
                if finished {
                    match phase {
                        Saved | Recovered => {
                            let name = recorder.recording_id().and_then(|id| {
                                Library::open(&database).ok()?.recordings().ok()?
                                    .into_iter().find(|row| row.id == id).map(|row| row.title)
                            });
                            let body = match (phase, name) {
                                (Saved, Some(name)) => format!("Saved as “{name}”."),
                                (Recovered, Some(name)) => format!("Recovered and saved as “{name}”."),
                                _ => "Recording saved.".into(),
                            };
                            notify("LocalMeet", &body);
                        }
                        Failed => notify("LocalMeet", "The recording could not be saved."),
                        _ => {}
                    }
                }
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
    Ok(())
}
