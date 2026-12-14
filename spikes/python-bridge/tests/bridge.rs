use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const MAX_FRAME: u64 = 4096;
const TIMEOUT: Duration = Duration::from_secs(5);

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    events: Receiver<Value>,
}

impl Worker {
    fn launch() -> Self {
        let python = std::env::var_os("LOCALMEET_PYTHON").unwrap_or_else(|| "python3.12".into());
        let worker_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("worker.py");
        let mut command = Command::new(python);
        command.args(["-I", "-u"]).arg(worker_path);
        Self::launch_command(command)
    }

    fn launch_command(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("launch Python worker");
        let input = child.stdin.take().expect("worker stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("worker stdout"));
        let (sender, events) = mpsc::sync_channel(4);
        thread::spawn(move || {
            loop {
                let mut frame = Vec::new();
                let amount = Read::by_ref(&mut stdout)
                    .take(MAX_FRAME + 1)
                    .read_until(b'\n', &mut frame)
                    .expect("read worker response");
                if amount == 0 {
                    break;
                }
                assert!(amount as u64 <= MAX_FRAME && frame.ends_with(b"\n"));
                let response = serde_json::from_slice(&frame).expect("parse worker response");
                if sender.send(response).is_err() {
                    break;
                }
            }
        });
        Self { child, input: Some(input), events }
    }

    fn send(&mut self, request: Value) {
        writeln!(self.input.as_mut().expect("worker stdin open"), "{request}").expect("send worker request");
    }

    fn expect(&self, id: u32, event: &str) -> Value {
        self.expect_with_timeout(id, event, TIMEOUT)
    }

    fn expect_with_timeout(&self, id: u32, event: &str, timeout: Duration) -> Value {
        let response = self.events.recv_timeout(timeout).expect("worker response");
        assert_eq!(response["version"], 1);
        assert_eq!(response["id"], id);
        assert_eq!(response["event"], event);
        response
    }

    fn hello(&mut self, id: u32) {
        self.send(json!({"version": 1, "id": id, "method": "hello"}));
        assert_eq!(self.expect(id, "ready")["capabilities"], json!(["cancellable_fixture"]));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn negotiates_versions_and_cancels_active_jobs() {
    let mut worker = Worker::launch();
    worker.send(json!({"version": 9, "id": 1, "method": "hello"}));
    assert_eq!(worker.expect(1, "error")["code"], "unsupported_version");
    worker.hello(2);
    for (start, cancel) in [(3, 4), (5, 6)] {
        worker.send(json!({"version": 1, "id": start, "method": "start"}));
        worker.expect(start, "started");
        worker.send(json!({"version": 1, "id": cancel, "method": "cancel", "job_id": start}));
        worker.expect(start, "cancelled");
        worker.expect(cancel, "cancel_ack");
    }
}

#[test]
fn detects_worker_exit_and_starts_replacement() {
    let mut worker = Worker::launch();
    worker.hello(1);
    worker.send(json!({"version": 1, "id": 2, "method": "start"}));
    worker.expect(2, "started");
    worker.send(json!({"version": 1, "id": 3, "method": "crash"}));
    assert_eq!(worker.events.recv_timeout(TIMEOUT), Err(RecvTimeoutError::Disconnected));
    assert_eq!(worker.child.wait().expect("reap crashed worker").code(), Some(23));
    let mut replacement = Worker::launch();
    replacement.hello(4);
}


#[test]
#[ignore = "requires the explicitly provisioned local ASR model and generated speech fixture"]
fn transcribes_with_real_offline_worker() {
    let profile = "(version 1) (allow default) (deny network*)";
    let python = std::env::var_os("LOCALMEET_ASR_PYTHON").expect("offline ASR Python");
    let audio = std::env::var_os("LOCALMEET_ASR_FIXTURE").expect("offline ASR fixture");
    let model = std::env::var_os("LOCALMEET_ASR_MODEL").expect("local ASR model");
    let reference_path = std::env::var_os("LOCALMEET_ASR_REFERENCE").expect("fixture reference text");
    let reference = std::fs::read_to_string(reference_path).expect("read reference text");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../offline-asr/worker.py");
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.args(["-p", profile]).arg(python).args(["-I", "-u"])
        .arg(script).arg(audio).arg(model)
        .env("HF_HUB_OFFLINE", "1").env("HF_HUB_DISABLE_IMPLICIT_TOKEN", "1");
    let mut worker = Worker::launch_command(command);
    worker.send(json!({"version": 1, "id": 1, "method": "hello"}));
    assert_eq!(worker.expect(1, "ready")["capabilities"], json!(["offline_asr"]));
    worker.send(json!({"version": 1, "id": 2, "method": "transcribe"}));
    let result = worker.expect_with_timeout(2, "transcribed", Duration::from_secs(90));

    fn normalized(text: &str) -> Vec<String> {
        text.split(|character: char| !character.is_ascii_alphabetic())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    }

    let expected = normalized(&reference);
    assert_eq!(normalized(result["text"].as_str().expect("worker transcript")), expected);
    let words = result["words"].as_array().expect("worker word timestamps");
    assert_eq!(words.len(), expected.len());
    let mut previous = 0.0;
    for word in words {
        let start = word["start"].as_f64().expect("word start");
        let end = word["end"].as_f64().expect("word end");
        assert!(start >= previous && end >= start);
        previous = start;
    }
    println!("Rust worker received {} expected words and ordered timestamps under network denial", words.len());
    drop(worker.input.take());
    assert!(worker.child.wait().expect("reap clean worker exit").success());
}
