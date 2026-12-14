use localmeet_core::embedding_worker::{EmbeddingSettings, LocalSemantic};
use localmeet_core::storage::Library;
use rusqlite::Connection;
use serde_json::json;
use std::{error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [database, python, worker, model, ollama] = args.as_slice() else {
        return Err("usage: check-semantic-worker NEW_DB PYTHON WORKER MODEL OLLAMA".into());
    };
    if database.exists() { return Err("test database already exists".into()); }
    let mut library = Library::open(database)?;
    let sql = Connection::open(database)?;
    for (i, text) in [
        "The recorder recovered the finalized media segments after the process stopped abruptly.",
        "The finance team planned a lunch menu with soup and strawberries.",
        "A new coffee machine arrived outside the conference room.",
    ].iter().enumerate() {
        let id = format!("fixture-{i}");
        sql.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
            VALUES(?1,?1,0,'ready','synthetic',?1,1000000)", [&id])?;
        library.save_local_transcript(&id, &serde_json::from_value(json!({
            "language":"en","model":"fixture","modelRevision":"one",
            "segments":[{"startUs":0,"endUs":500000,"text":text,"words":[]}]
        }))?)?;
    }
    let runtime = LocalSemantic::new(database.clone(), database.parent().unwrap().join("worker"), Some(EmbeddingSettings {
        python: python.clone(), worker: worker.clone(), model: model.clone(), ollama: ollama.clone(),
    }));
    let query = "What happened after the unexpected shutdown?";
    let cancelled = runtime.start(query)?;
    assert!(runtime.start(query).is_err());
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    let results = runtime.start(query)?.finish()?;
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].recording_id, "fixture-0");
    library.edit_recording_details("fixture-1", "fixture-1", &[], Some(&["Finance".into()]))?;
    let scoped = runtime.start_in_collection("lunch menu", Some("Finance"))?.finish()?;
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].recording_id, "fixture-1");
    let count = || sql.query_row("SELECT count(*) FROM embeddings", [], |row| row.get::<_, i64>(0));
    assert_eq!(count()?, 3);
    let original = library.preferred_transcript("fixture-0")?.unwrap();
    library.edit_transcript("fixture-0", &original.id, &["The engineering team presented its color palette.".into()])?;
    let second = runtime.start(query)?.finish()?;
    assert_eq!(count()?, 4);
    assert_eq!(second.len(), 3);
    assert!(!second.iter().any(|hit| hit.text.contains("finalized media")));
    assert!(second.iter().any(|hit| hit.text.contains("color palette")));
    println!("Actual local worker: cancellation/restart, 3 initial vectors, relevant passage first, fresh edited revision indexed, superseded passage excluded.");
    Ok(())
}
