use super::{
    ActivityGate, Database, Recorder,
    providers::{Provider, validate},
};
use localmeet_core::{
    analysis::{AnalysisView, CLOUD_PROMPT, MeetingInput, MeetingItem},
    storage::Library,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Instant,
};
use tauri::State;

static REQUEST: Mutex<Option<Child>> = Mutex::new(None);
static PREVIEW: Mutex<Option<(String, Instant)>> = Mutex::new(None);
const FAILURE: &str = "Could not complete the summary request. Try again.";
const INVALID: &str = "The provider returned an incomplete or invalid summary.";
const STALE: &str = "Review the current transcript again before sending.";

pub fn cancel() {
    PREVIEW.lock().unwrap().take();
    if let Some(child) = REQUEST.lock().unwrap().as_mut() {
        let _ = child.kill();
    }
}

impl Provider {
    fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Gemini => ("gemini", "Google Gemini", "gemini-3.1-flash-lite"),
            Self::OpenAI => ("openai", "OpenAI", "gpt-4.1-mini"),
        }
    }
}

#[derive(serde::Serialize)]
pub struct Preview {
    token: String,
    text: String,
    model: String,
}

fn payload(input: &MeetingInput) -> Result<String, String> {
    let lines: Vec<_> = input
        .segments
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"id":i+1,"text":s.text}))
        .collect();
    if lines.is_empty() {
        return Err("No speech to summarize.".into());
    }
    let text = serde_json::to_string(&lines).map_err(|_| INVALID)?;
    if text.len() > 240_000 {
        return Err("This transcript exceeds the cloud limit. Choose Local AI.".into());
    }
    Ok(text)
}
fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
fn signature(
    id: &str,
    provider: Provider,
    model: &str,
    input: &MeetingInput,
    text: &str,
) -> String {
    digest(
        &json!([
            id,
            provider.details(),
            model,
            input.transcript_id,
            text,
            CLOUD_PROMPT
        ])
        .to_string(),
    )
}

#[tauri::command]
pub async fn preview_summary(
    database: State<'_, Database>,
    id: String,
    provider: Provider,
    model: Option<String>,
) -> Result<Preview, String> {
    let input = Library::open(&database.0)
        .and_then(|lib| lib.meeting_input(&id))
        .map_err(|e| e.to_string())?;
    let text = payload(&input)?;
    let model = model.as_deref().unwrap_or(provider.details().2);
    if !super::providers::summary_model(provider, model) {
        return Err("Choose a valid summary model.".into());
    }
    let token = signature(&id, provider, model, &input, &text);
    *PREVIEW.lock().unwrap() = Some((token.clone(), Instant::now()));
    Ok(Preview {
        token,
        text,
        model: model.into(),
    })
}

fn request(
    provider: Provider,
    model: &str,
    text: &str,
    key: &[u8],
) -> Result<(Child, Vec<u8>), String> {
    validate(key)?;
    if !super::providers::summary_model(provider, model) {
        return Err("Invalid summary model.".into());
    }
    let schema = json!({"type":"object","additionalProperties":false,"required":["items"],"properties":{
        "items":{"type":"array","items":{"type":"object","additionalProperties":false,
        "required":["kind","body","evidence"],"properties":{
        "kind":{"type":"string","enum":["summary","decision","action","question","risk"]},
        "body":{"type":"string"},"evidence":{"type":"array","items":{"type":"integer"}}}}}}});
    let mut generation = json!({
        "responseMimeType": "application/json",
        "maxOutputTokens": 8192
    });
    if matches!(provider, Provider::Gemini) {
        let mut bounded = schema.clone();
        bounded["properties"]["items"]["maxItems"] = json!(24);
        bounded["properties"]["items"]["items"]["properties"]["evidence"]["maxItems"] = json!(5);
        generation["responseJsonSchema"] = bounded;
        if model == "gemini-3.1-flash-lite" {
            generation["thinkingConfig"] = json!({"thinkingLevel":"minimal"});
        }
    }
    let instructions = CLOUD_PROMPT;
    let (url, header, body) = match provider {
        Provider::Gemini => (
            format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            ),
            "x-goog-api-key: ",
            json!({"systemInstruction":{"parts":[{"text":instructions}]},
            "contents":[{"parts":[{"text":text}]}],"generationConfig":generation}),
        ),
        Provider::OpenAI => (
            "https://api.openai.com/v1/chat/completions".into(),
            "Authorization: Bearer ",
            json!({"model":model,"store":false,"max_completion_tokens":8192,"messages":[{"role":"system","content":instructions},{"role":"user","content":text}],
            "response_format":{"type":"json_schema","json_schema":{"name":"meeting","strict":true,"schema":schema}}}),
        ),
    };
    // Double-quoted curl config values escape quotes and backslashes. Both inputs stay off argv.
    let credential = format!("{header}{}", std::str::from_utf8(key).map_err(|_| FAILURE)?);
    let config = format!(
        "header = {}\ndata-binary = {}\n",
        json!(credential),
        json!(body.to_string())
    );
    let child = Command::new("/usr/bin/curl")
        .env_clear()
        .args([
            "-q",
            "-fsS",
            "--proto",
            "=https",
            "--max-time",
            "300",
            "--max-filesize",
            "1048576",
            "-H",
            "Content-Type: application/json",
            "--config",
            "-",
            &url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILURE)?;
    Ok((child, config.into_bytes()))
}

fn decode(
    bytes: &[u8],
    input: &MeetingInput,
    provider: Provider,
) -> Result<Vec<MeetingItem>, String> {
    let response: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let content = match provider {
        Provider::Gemini => &response["candidates"][0]["content"]["parts"][0]["text"],
        Provider::OpenAI => &response["choices"][0]["message"]["content"],
    };
    #[derive(serde::Deserialize)]
    struct Summary {
        items: Vec<MeetingItem>,
    }
    let mut summary: Summary =
        serde_json::from_str(content.as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
    if !summary.items.iter().any(|i| i.kind == "summary") {
        return Err(INVALID.into());
    }
    for item in &mut summary.items {
        for id in &mut item.evidence {
            if *id < 1 {
                return Err(INVALID.into());
            }
            *id = input
                .segments
                .get((*id - 1) as usize)
                .ok_or(INVALID)?
                .segment_id;
        }
    }
    Ok(summary.items)
}

#[tauri::command]
pub async fn send_summary(
    app: tauri::AppHandle,
    id: String,
    provider: Provider,
    token: String,
    model: String,
) -> Result<AnalysisView, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let model = model.as_str();
        let key = provider
            .key()?
            .ok_or("Save a provider key in Settings first.")?;
        let mut library = Library::open(&app.state::<Database>().0).map_err(|e| e.to_string())?;
        let gate = app.state::<ActivityGate>();
        let guard = gate.0.lock().unwrap();
        if app.state::<Recorder>().is_active() {
            return Err("Stop recording before summarizing.".into());
        }
        let mut active = REQUEST.lock().unwrap();
        if active.is_some() {
            return Err("Another cloud summary is running.".into());
        }
        let input = library.meeting_input(&id).map_err(|e| e.to_string())?;
        let text = payload(&input)?;
        let (expected, created) = PREVIEW.lock().unwrap().take().ok_or(STALE)?;
        if token != expected
            || created.elapsed().as_secs() > 600
            || signature(&id, provider, model, &input, &text) != expected
        {
            return Err(STALE.into());
        }
        let (adapter, label, _) = provider.details();
        let approval = digest(&format!("{token}{created:?}"));
        library
            .cloud_event(&id, &input.transcript_id, label, &approval, "approved")
            .map_err(|e| e.to_string())?;
        let (mut child, config) = request(provider, model, &text, &key)?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        *active = Some(child);
        drop(active);
        drop(guard);
        let sent = stdin.write_all(&config);
        drop(stdin);
        let mut bytes = Vec::new();
        let read = stdout.take(1048577).read_to_end(&mut bytes);
        let mut child = REQUEST.lock().unwrap().take().unwrap();
        let status = child.wait();
        let result = (|| -> Result<AnalysisView, String> {
            match status.as_ref().ok().and_then(|exit| exit.code()) {
                Some(28) => return Err(format!("{model} timed out after 5 minutes. Review the transcript to try again.")),
                Some(22) => return Err("The provider rejected the request. Check model access and quota in Settings.".into()),
                Some(6 | 7 | 35 | 56) => return Err("Could not reach the summary provider. Check your connection.".into()),
                _ => {}
            }
            if sent.is_err()
                || read.is_err()
                || bytes.len() > 1048576
                || !status.is_ok_and(|s| s.success())
            {
                return Err(FAILURE.into());
            }
            let items = decode(&bytes, &input, provider)?;
            let latest = library.meeting_input(&id).map_err(|e| e.to_string())?;
            if latest.transcript_id != input.transcript_id {
                return Err(STALE.into());
            }
            library
                .store_analysis(
                    &input.transcript_id,
                    &format!("{label} · {model}"),
                    &digest(model),
                    &items,
                    adapter,
                    label,
                )
                .map_err(|e| e.to_string())?;
            library
                .preferred_analysis(&id)
                .map_err(|e| e.to_string())?
                .filter(|v| v.transcript_id == input.transcript_id)
                .ok_or_else(|| STALE.into())
        })();
        library
            .cloud_event(
                &id,
                &input.transcript_id,
                label,
                &approval,
                if result.is_ok() { "saved" } else { "failed" },
            )
            .map_err(|e| e.to_string())?;
        result
    })
    .await
    .map_err(|_| FAILURE)?
}

/// Exercise the production cancellation slot without sending credentials or meeting data.
#[cfg(all(test, feature = "desktop-acceptance"))]
pub(super) fn check_transfer_preemption(start_recording: impl FnOnce()) {
    use std::net::TcpListener;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/summary", listener.local_addr().unwrap());
    let child = Command::new("/usr/bin/curl")
        .env_clear()
        .args(["-q", "--silent", "--max-time", "10", "--data", "fixture-only", &url])
        .stdout(Stdio::null())
        .spawn().unwrap();
    *REQUEST.lock().unwrap() = Some(child);
    let started = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(started.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("Loopback server failed: {error}"),
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut request = Vec::new();
    let mut buffer = [0u8; 512];
    while !request.ends_with(b"fixture-only") {
        let count = stream.read(&mut buffer).unwrap();
        assert!(count > 0 && request.len() < 4096);
        request.extend_from_slice(&buffer[..count]);
    }
    // Hold the response open so natural completion cannot count as cancellation.
    assert!(REQUEST.lock().unwrap().as_mut().unwrap().try_wait().unwrap().is_none());
    start_recording();
    let mut child = REQUEST.lock().unwrap().take().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    assert_eq!(stream.read(&mut buffer).unwrap(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> MeetingInput {
        MeetingInput {
            transcript_id: "private-revision".into(),
            prompt: "Summarize the meeting.",
            segments: vec![localmeet_core::analysis::Evidence {
                segment_id: 672,
                start_us: 123456,
                end_us: 987654,
                text: "The team chose Friday.".into(),
            }],
        }
    }

    #[test]
    fn numbered_text_only_and_bound_consent() {
        let mut input = fixture();
        let text = payload(&input).unwrap();
        assert_eq!(text, r#"[{"id":1,"text":"The team chose Friday."}]"#);
        let token = signature("a", Provider::Gemini, "gemini-test", &input, &text);
        assert_ne!(
            token,
            signature("a", Provider::Gemini, "gemini-other", &input, &text)
        );
        assert_ne!(
            token,
            signature("b", Provider::Gemini, "gemini-test", &input, &text)
        );
        assert_ne!(
            token,
            signature("a", Provider::OpenAI, "gpt-4.1", &input, &text)
        );
        input.transcript_id = "edited".into();
        assert_ne!(
            token,
            signature("a", Provider::Gemini, "gemini-test", &input, &text)
        );
        *PREVIEW.lock().unwrap() = Some((token, Instant::now()));
        cancel();
        assert!(PREVIEW.lock().unwrap().is_none());
    }

    #[test]
    fn both_adapters_restore_only_valid_citations() {
        let input = fixture();
        for evidence in [1, 0, 672, -1] {
            let text = json!({"items":[{"kind":"summary","body":"Friday","evidence":[evidence]}]})
                .to_string();
            for (provider, response) in [
                (
                    Provider::Gemini,
                    json!({"candidates":[{"content":{"parts":[{"text":text}]}}]}),
                ),
                (
                    Provider::OpenAI,
                    json!({"choices":[{"message":{"content":text}}]}),
                ),
            ] {
                let result = decode(&serde_json::to_vec(&response).unwrap(), &input, provider);
                if evidence == 1 {
                    assert_eq!(result.unwrap()[0].evidence, [672]);
                } else {
                    assert!(result.is_err());
                }
            }
        }
    }

    #[test]
    #[ignore = "Live Gemini check using a fictional long meeting"]
    fn live_long_gemini_summary() {
        let mut input = fixture();
        for n in 2..=362 {
            input.segments.push(localmeet_core::analysis::Evidence {
                segment_id: 671 + n,
                start_us: n * 4_000_000,
                end_us: n * 4_000_000 + 3_000_000,
                text: format!("We reviewed sample {n} during the Friday launch rehearsal."),
            });
        }
        let provider = Provider::Gemini;
        let key = provider.key().unwrap().expect("Gemini key required");
        let (mut child, config) = request(provider, provider.details().2, &payload(&input).unwrap(), &key).unwrap();
        child.stdin.take().unwrap().write_all(&config).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let items = decode(&output.stdout, &input, provider).unwrap();
        assert!(items.len() <= 24);
        assert!(items.iter().any(|item| item.kind == "summary" && !item.body.is_empty()));
        assert!(items.iter().all(|item| (1..=5).contains(&item.evidence.len())));
    }

    #[test]
    #[ignore = "Explicit live Gemini check with one synthetic statement"]
    fn live_gemini_fixture() {
        let provider = Provider::Gemini;
        let input = fixture();
        let key = provider.key().unwrap().expect("Gemini key required");
        let (mut child, config) = request(
            provider,
            provider.details().2,
            &payload(&input).unwrap(),
            &key,
        )
        .unwrap();
        child.stdin.take().unwrap().write_all(&config).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let items = decode(&output.stdout, &input, provider).unwrap();
        assert!(items.iter().any(|item| item.kind == "summary"
            && !item.body.trim().is_empty()
            && item.evidence == [672]));
        assert!(items.iter().any(|item| matches!(item.kind.as_str(), "summary" | "decision")
            && item.body.contains("Friday")
            && item.evidence == [672]));
    }
}
