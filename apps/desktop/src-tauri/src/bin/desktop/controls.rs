#[path = "recording_menu.rs"]
mod recording_menu;
use recording_menu::Action;
use super::{ActivityGate, Recorder};
use localmeet_core::capture::CapturePhase::*;
use std::{process::Command, thread, time::Duration};
use tauri::{
    Manager,
    menu::{Menu, MenuItem},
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

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    let item =
        |id: &str, label: &str, enabled| MenuItem::with_id(app, id, label, enabled, None::<&str>);
    let status = item("rec-status", "LocalMeet · Ready", false)?;
    let pause = item(Action::Pause.id(), "Pause", false)?;
    let resume = item(Action::Resume.id(), "Resume", false)?;
    let stop = item(Action::Stop.id(), "Stop and Save", false)?;
    let show = item("rec-open", "Open LocalMeet", true)?;
    let menu = Menu::with_items(app, &[&status, &pause, &resume, &stop, &show])?;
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
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
                return;
            }
            let result = recording_menu::dispatch(&app.state::<Recorder>(), id);
            if let Err(message) = result {
                eprintln!("Recording control: {message}");
            }
        })
        .build(app)?;
    let recorder = app.state::<Recorder>().inner().clone();
    thread::spawn(move || {
        let mut last = None;
        loop {
            let phase = recorder.phase();
            if last != Some(phase) {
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
                let _ = pause.set_enabled(Action::Pause.enabled(phase));
                let _ = resume.set_enabled(Action::Resume.enabled(phase));
                let _ = stop.set_enabled(Action::Stop.enabled(phase));
                let _ = tray.set_title(Some(title));
                let _ = tray.set_tooltip(Some(format!("LocalMeet · {label}")));
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
    Ok(())
}
