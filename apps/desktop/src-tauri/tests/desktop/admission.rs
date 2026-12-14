//! Run with cargo test --features desktop-acceptance --bin localmeet-desktop capture_preempts_and_blocks_every_inference_command -- --ignored --nocapture.
//! Reads an installed runtime/model store. All database, audio, worker and recorder state is disposable.
use super::*;
use serde_json::{json, Value};
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, process::Command, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use tauri::{async_runtime::block_on, test::{mock_app, MockRuntime}, AppHandle};

type App = AppHandle<MockRuntime>;
const SPEECH: &str = "The team agreed to release the internal pilot on Friday. Maya will prepare the release checklist by Thursday.";
const QUESTION: &str = "When will the internal pilot be released?";

fn wait_for(reason: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(150);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {reason}");
        thread::sleep(Duration::from_millis(15));
    }
}

fn start_capture(app: &App) {
    start_recording(None, app.state(), app.state(), app.state(), app.state(), app.state(), app.state(),
        app.state(), app.state(), app.state(), app.state(), app.state()).expect("start recording");
    wait_for("recording", || serde_json::to_value(capture_status(app.state())).unwrap()["phase"] == "recording");
}

fn pause_capture(app: &App) {
    pause_recording(app.state()).unwrap();
    wait_for("paused", || serde_json::to_value(capture_status(app.state())).unwrap()["phase"] == "paused");
}

fn stop_capture(app: &App) {
    stop_recording(app.state()).unwrap();
    wait_for("capture to finalize", || !app.state::<Recorder>().is_active());
}

fn transcribe(app: &App, id: &str, multi: bool) -> Result<JobStatus, String> {
    start_transcription(id.into(), Some(multi), None, None, app.state(), app.state(), app.state(), app.state())
}

fn asr_status(app: &App, id: &str, multi: bool) -> JobStatus {
    transcription_status(id.into(), Some(multi), None, None, app.state(), app.state()).unwrap()
}

#[derive(Clone, Copy, Debug)]
enum Operation { Search, Summary, Speakers, AskRetrieval, AskAnswer }

impl Operation {
    fn run(self, app: &App, id: &str) -> Result<(), String> {
        match self {
            Self::Search => {
                let hits = block_on(search_meaning(QUESTION.into(), None, None, app.state(), app.state(), app.state()))?;
                assert!(hits.iter().any(|hit| hit.recording_id == id));
            }
            Self::Summary => {
                let summary = block_on(generate_meeting_analysis(id.into(), app.state(), app.state(), app.state()))?;
                assert!(summary.items.iter().any(|item| item.kind == "summary" && !item.evidence.is_empty()));
            }
            Self::Speakers => {
                let view = block_on(suggest_speakers(app.state(), app.state(), app.state(), id.into()))?;
                assert!(view.segments.iter().any(|segment| segment.speaker.is_some()));
            }
            Self::AskRetrieval | Self::AskAnswer => {
                let answer = block_on(ask_library(app.state(), app.state(), app.state(), app.state(), QUESTION.into(), None, None))?;
                match answer.status.as_str() {
                    "answered" => assert!(answer.evidence.iter().any(|hit| hit.recording_id == id)),
                    "insufficient" => assert!(answer.evidence.is_empty()),
                    unexpected => panic!("Unexpected Q&A status {unexpected}"),
                }
                println!("Q&A retry status: {}", answer.status);
            }
        }
        Ok(())
    }

    fn active(self, scratch: &Path) -> bool {
        let key = match self {
            Self::Search | Self::AskRetrieval => "query", Self::Summary => "transcriptId",
            Self::Speakers => "inputSource", Self::AskAnswer => "question",
        };
        fs::read_dir(scratch).unwrap().flatten().any(|entry| {
            fs::read(entry.path().join("request.json")).ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|payload| !payload[key].is_null())
        })
    }
}

#[test]
#[ignore = "requires the installed macOS runtime and the five pinned managed models"]
fn capture_preempts_and_blocks_every_inference_command() {
    let root = env::temp_dir().join(format!("localmeet-admission-{}-{}", std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir(&root).unwrap();
    println!("Disposable library and logs: {}", root.display());
    let db = root.join("library.sqlite");
    let scratch = root.join("asr-work");
    let resources = env::var_os("LOCALMEET_ACCEPTANCE_RESOURCES").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Applications/LocalMeet AI.app/Contents/Resources"));
    let models = env::var_os("LOCALMEET_ACCEPTANCE_MODELS").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env::var_os("HOME").unwrap()).join("Library/Application Support/dev.localmeet.desktop/models")
    });
    let scripts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../services/ai-engine").canonicalize().unwrap();
    let runtime = resources.join("runtime");
    let python = runtime.join("asr/bin/python");
    let ollama = runtime.join("ollama/ollama");

    // Emulate the helper protocol deterministically without opening anyone's microphone or display.
    let helper = root.join("capture-fixture");
    fs::write(&helper, "#!/bin/sh\necho 'LOCALMEET recording'\nwhile read -r cmd; do\ncase \"$cmd\" in pause) echo 'LOCALMEET paused';; stop) exit 0;; esac\ndone\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let app = mock_app();
    let app = app.handle();
    app.manage(ActivityGate(Mutex::new(())));
    app.manage(Recorder::new(helper, root.join("recordings"), db.clone()));
    app.manage(BackupRuntime::default());
    app.manage(MediaRuntime::new(db.clone(), scratch.clone(), Some(python.clone()), scripts.join("render_media.py")));
    app.manage(ImportRuntime::new(db.clone(), scratch.clone(), Some(python.clone()), scripts.join("import_media.py")));
    let asr_settings = |model| Some(AsrSettings { python: python.clone(), model: models.join(model),
        worker: scripts.join("transcribe.py"), stitch: scripts.join("stitch_audio.py") });
    app.manage(LocalAsr::new(db.clone(), scratch.clone(), asr_settings("distil-whisper-large-v3")));
    app.manage(MultilingualAsr(LocalAsr::multilingual(db.clone(), scratch.clone(), asr_settings("whisper-large-v3"))));
    let settings = |worker, model| Some(EmbeddingSettings {
        python: python.clone(), ollama: ollama.clone(), worker: scripts.join(worker), model: models.join(model),
    });
    let generation = "qwen2.5-7b/Qwen2.5-7B-Instruct-Q4_K_M.gguf";
    app.manage(LocalSemantic::new(db.clone(), scratch.clone(), settings("embed.py", "bge-small/bge-small-en-v1.5-f16.gguf")));
    app.manage(LocalAnalysis::new(db.clone(), scratch.clone(), settings("analyze.py", generation)));
    app.manage(LocalKnowledge::new(db.clone(), scratch.clone(), settings("answer.py", generation)));
    app.manage(SpeakerRuntime::new(db.clone(), scratch.clone(), Some(runtime.join("speaker/bin/python")),
        Some(models.join("wespeaker/voxceleb_resnet34_LM.onnx")), scripts.join("speaker.py")));

    cloud::check_transfer_preemption(|| start_capture(app));
    stop_capture(app);
    println!("PASS active loopback summary transfer: recording killed curl and closed the connection");

    let aiff = root.join("speech.aiff");
    let wav = root.join("speech.wav");
    assert!(Command::new("/usr/bin/say").arg("-o").arg(&aiff).arg(SPEECH).status().unwrap().success());
    assert!(Command::new(runtime.join("tools/ffmpeg")).args(["-v", "error", "-i"]).arg(aiff).args(["-ar", "16000", "-ac", "1"])
        .arg(&wav).status().unwrap().success());
    let id = app.state::<ImportRuntime>().start(&wav).unwrap().finish().unwrap();

    for multi in [false, true] {
        assert_eq!(transcribe(app, &id, multi).unwrap().state, "running");
        start_capture(app);
        wait_for("transcription cancellation", || asr_status(app, &id, multi).state == "cancelled");
        assert!(transcribe(app, &id, multi).err().unwrap().contains("Stop recording"));
        pause_capture(app);
        assert!(transcribe(app, &id, multi).err().unwrap().contains("Stop recording"));
        stop_capture(app);
        assert_eq!(transcribe(app, &id, multi).unwrap().state, "running");
        wait_for("transcription retry", || {
            let job = asr_status(app, &id, multi);
            assert_ne!(job.state, "failed");
            job.state == "completed" && job.word_count.unwrap_or(0) > 0
        });
        println!("PASS {} transcription: preempted, denied during capture, retry saved timed words", if multi { "multilingual" } else { "English" });
    }

    // The same known evidence is used regardless of either speech model's wording.
    Library::open(&db).unwrap().save_local_transcript(&id, &serde_json::from_value(json!({
        "language": "en", "model": "admission-fixture", "modelRevision": "1",
        "segments": [{"startUs":0, "endUs":4000000, "text":SPEECH, "words":[]}]
    })).unwrap()).unwrap();

    let lease = app.state::<BackupRuntime>().start(&scratch).unwrap();
    thread::scope(|scope| {
        let summary = scope.spawn(|| Operation::Summary.run(app, &id));
        let speakers = scope.spawn(|| Operation::Speakers.run(app, &id));
        thread::sleep(Duration::from_millis(250));
        assert!(!summary.is_finished() && !speakers.is_finished(), "requests should still be waiting for the lease");
        start_capture(app);
        assert!(summary.join().unwrap().unwrap_err().contains("Stop recording"));
        assert!(speakers.join().unwrap().unwrap_err().contains("Stop recording"));
        stop_capture(app);
    });
    drop(lease);
    println!("PASS queued summary and speakers: recording started while their lease was busy");

    for op in [Operation::Search, Operation::AskRetrieval, Operation::AskAnswer, Operation::Summary, Operation::Speakers] {
        thread::scope(|scope| {
            let running = scope.spawn(|| op.run(app, &id));
            wait_for("active inference request", || {
                assert!(!running.is_finished(), "{op:?} ended before capture");
                op.active(&scratch)
            });
            start_capture(app);
            let error = running.join().unwrap().unwrap_err();
            assert!(error.contains("cancelled"), "{op:?}: {error}");
            assert!(op.run(app, &id).unwrap_err().contains("Stop recording"));
            pause_capture(app);
            assert!(op.run(app, &id).unwrap_err().contains("Stop recording"));
            stop_capture(app);
        });
        op.run(app, &id).unwrap();
        println!("PASS {op:?}: preempted, denied while recording and paused, retry returned a result");
    }
    fs::remove_dir_all(root).unwrap();
}
