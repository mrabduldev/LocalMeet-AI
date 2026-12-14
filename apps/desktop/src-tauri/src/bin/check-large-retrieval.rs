use localmeet_core::{embedding_worker::{EmbeddingSettings, LocalSemantic}, storage::Library};
use rusqlite::Connection;
use serde_json::json;
use std::{path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, python, worker, model, ollama] = args.as_slice() else {
        return Err("usage: check-large-retrieval NEW_DB PYTHON WORKER MODEL OLLAMA".into());
    };
    if db.exists() { return Err("database already exists".into()); }
    let mut library = Library::open(db)?;
    let conn = Connection::open(db)?;
    let topics = ["team lunch orders", "office supply receipts", "monthly cafeteria invoice",
                  "coffee machine maintenance", "office seating map", "garden landscaping",
                  "bus schedule", "warehouse shipping labels"];
    for (r, topic) in topics.iter().enumerate() {
        let id = format!("meeting-{r}");
        conn.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
            VALUES(?1,?1,0,'ready','synthetic',?1,1280000000)", [&id])?;
        let segments: Vec<_> = (0..128).map(|i| {
            let text = if r == 5 && i == 77 {
                "The security incident response team chose a seven-minute failover recovery target for the primary database.".to_string()
            } else {
                format!("Meeting note {i}: we reviewed {topic}, recorded routine follow-up items, and assigned checklist number {}.", r*128+i)
            };
            json!({"startUs":i*10000000,"endUs":i*10000000+5000000,"text":text,"words":[]})
        }).collect();
        library.save_local_transcript(&id, &serde_json::from_value(json!({
            "language":"en", "model":"fixture", "modelRevision":"one", "segments":segments
        }))?)?;
    }
    let runtime = LocalSemantic::new(db.clone(), db.parent().unwrap().join("worker"), Some(EmbeddingSettings {
        python: python.clone(), worker: worker.clone(), model: model.clone(), ollama: ollama.clone()
    }));
    let query = "What failover recovery target did the security incident response team choose for the primary database?";
    let cancelled = runtime.start(query)?;
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    let begin = Instant::now();
    let hits = runtime.start(query)?.finish()?;
    assert_eq!(hits.len(), 20);
    assert_eq!(hits[0].recording_id, "meeting-5");
    assert_eq!(hits[0].start_us, 770000000);
    assert!(hits[0].text.contains("seven-minute"));
    assert!(hits.windows(2).all(|pair| pair[0].score >= pair[1].score));
    let count = || conn.query_row("SELECT count(*) FROM embeddings", [], |row| row.get::<_, i64>(0));
    assert_eq!(count()?, 1024);
    println!("Actual model indexed 1024 segments in {:.2}s; correct top passage at {:.3}; bounded top 20.", begin.elapsed().as_secs_f64(), hits[0].score);
    let begin = Instant::now();
    let second = runtime.start(query)?.finish()?;
    assert_eq!(second[0].segment_id, hits[0].segment_id);
    assert_eq!(count()?, 1024);
    println!("Repeat completed in {:.2}s with no duplicate vectors; recording-priority cancellation passed.", begin.elapsed().as_secs_f64());
    Ok(())
}
