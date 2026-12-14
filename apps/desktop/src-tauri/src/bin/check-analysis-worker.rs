use localmeet_core::{analysis_worker::{AnalysisSettings, LocalAnalysis}, storage::Library};
use rusqlite::Connection;
use serde_json::json;
use std::{error::Error, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [database, python, worker, model, ollama] = args.as_slice() else {
        return Err("usage: check-analysis-worker NEW_DB PYTHON WORKER MODEL OLLAMA".into());
    };
    if database.exists() { return Err("test database already exists".into()); }
    let mut library = Library::open(database)?;
    let sql = Connection::open(database)?;
    sql.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
        VALUES('meeting','Synthetic meeting',0,'ready','synthetic','fixture',4000000)", [])?;
    let texts = [
        "We agreed to release the internal pilot on Friday.",
        "Maya will prepare the release checklist by Thursday.",
        "The remaining risk is that the test server may run out of disk space.",
        "We still need to answer this question: Who will handle weekend support?",
    ];
    library.save_local_transcript("meeting", &serde_json::from_value(json!({
        "language":"en","model":"fixture","modelRevision":"one",
        "segments": texts.iter().enumerate().map(|(i, text)| json!({
            "startUs": i * 1000000, "endUs": i * 1000000 + 500000, "text": text, "words": []
        })).collect::<Vec<_>>(),
    }))?)?;
    let runtime = LocalAnalysis::new(database.clone(), database.parent().unwrap().join("worker"), Some(AnalysisSettings {
        python: python.clone(), worker: worker.clone(), model: model.clone(), ollama: ollama.clone(),
    }));
    let cancelled = runtime.start("meeting")?;
    assert!(runtime.start("meeting").is_err());
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    assert!(library.preferred_analysis("meeting")?.is_none());
    let before = Instant::now();
    let view = runtime.start("meeting")?.finish()?;
    println!("Generation completed in {:.1}s", before.elapsed().as_secs_f64());
    for item in &view.items {
        println!("{}: {} (evidence: {:?})", item.kind, item.body, item.evidence.iter().map(|ref_| ref_.text.as_str()).collect::<Vec<_>>());
    }
    for (kind, expected) in [
        ("summary", "pilot"), ("decision", "Friday"), ("action", "checklist"),
        ("question", "support"), ("risk", "disk space"),
    ] {
        assert!(view.items.iter().any(|item| item.kind == kind
            && item.body.to_lowercase().contains(&expected.to_lowercase())
            && item.evidence.iter().any(|ref_| ref_.text.to_lowercase().contains(&expected.to_lowercase()))),
            "Missing expected cited {kind}: {expected}");
    }
    assert!(view.items.iter().all(|item| item.evidence_status == "unverified"));
    let saved = library.preferred_analysis("meeting")?.unwrap();
    assert_eq!(saved.transcript_id, view.transcript_id);
    assert_eq!(saved.items.len(), view.items.len());
    let edited = library.edit_transcript("meeting", &view.transcript_id, &[
        "The pilot release is postponed.".into(), texts[1].into(), texts[2].into(), texts[3].into()
    ])?;
    assert_ne!(edited, view.transcript_id);
    assert!(library.preferred_analysis("meeting")?.is_none());
    println!("Verified model output, evidence timestamps, durable result, and stale revision exclusion.");
    Ok(())
}
