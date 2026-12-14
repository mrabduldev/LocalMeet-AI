use localmeet_core::{capture::{CaptureOptions, Recorder}, storage::Library};
use serde_json::Value;
use std::{path::PathBuf, time::{Instant,Duration},thread};
fn wait(recorder: &Recorder, phase: &str, timeout: u64) -> Result<Value, Box<dyn std::error::Error>> {
    let deadline = Instant::now()+Duration::from_secs(timeout);
    loop {
        let state=serde_json::to_value(recorder.status())?;
        if state["phase"]==phase { return Ok(state); }
        if matches!(state["phase"].as_str(),Some("recovered"|"failed"|"cancelled")) || Instant::now()>deadline {
            return Err(format!("Expected {phase}, observed {state}").into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args:Vec<PathBuf>=std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [root,helper, rest @ ..]=args.as_slice() else { return Err("usage: check-live-lifecycle EMPTY_DIRECTORY CAPTURE_HELPER [--sync]".into()); };
    let sync = rest.first().is_some_and(|x| x.as_os_str()=="--sync");
    let active = if sync { 12 } else { 5 };
    let db=root.join("library.sqlite");
    let recorder=Recorder::new(helper.clone(),root.join("recordings"),db.clone());
    let devices=recorder.devices()?;
    let mic=devices.microphones.iter().find(|d|d.name.contains("MacBook") || d.id=="BuiltInMicrophoneDevice").ok_or("Built-in mic unavailable")?;
    let camera=devices.cameras.iter().find(|d| d.name.contains("FaceTime")).ok_or("FaceTime camera unavailable")?;
    let options=CaptureOptions { camera_device:Some(camera.id.clone()), microphone_device:Some(mic.id.clone()),isolate_tone_fixture:Some(true), ..CaptureOptions::default() };
    recorder.start_with_options(options)?;
    let r=(|| -> Result<(),Box<dyn std::error::Error>> {
        wait(&recorder,"recording",80)?;
        println!("Recording started with selected built-in devices.");
        thread::sleep(Duration::from_secs(active));
        recorder.add_marker("Before pause")?;
        recorder.pause()?;
        wait(&recorder,"paused",10)?;
        let pause=Instant::now();
        println!("Pause acknowledged.");
        thread::sleep(Duration::from_secs(4));
        recorder.resume()?;
        wait(&recorder,"recording",10)?;
        println!("Resume acknowledged after {:.2}s.",pause.elapsed().as_secs_f64());
        thread::sleep(Duration::from_secs(active));
        recorder.add_marker("After resume")?;
        recorder.stop()?;
        let saved=wait(&recorder,"saved",60)?;
        let id=saved["recordingId"].as_str().ok_or("Missing recording ID")?;
        let library=Library::open(&db)?;
        let markers=library.markers(id)?;
        assert_eq!(markers.len(),2);
        assert_eq!(markers[0].label,"Before pause");
        assert_eq!(markers[1].label,"After resume");
        let separation=markers[1].position_us-markers[0].position_us;
        assert!(((active as i64*1_000_000-500_000)..=(active as i64*1_000_000+1_000_000)).contains(&separation), "marker timeline includes pause: {separation}");
        let recordings=library.recordings()?;
        let record=recordings.iter().find(|item|item.id==id).unwrap();
        println!("Saved status {saved}, marker positions {} and {} us; recording catalog: {}",markers[0].position_us,markers[1].position_us,serde_json::to_string(record)?);
        Ok(())
    })();
    if r.is_err() && recorder.is_active() { let _=recorder.stop(); }
    r
}
