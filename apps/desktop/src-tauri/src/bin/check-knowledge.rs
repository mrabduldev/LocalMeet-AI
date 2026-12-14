use localmeet_core::{embedding_worker::{EmbeddingSettings, LocalSemantic}, analysis_worker::AnalysisSettings, knowledge::LocalKnowledge, storage::Library};
use rusqlite::Connection;
use serde_json::json;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, python, embed, generation, scripts, ollama] = args.as_slice() else {
        return Err("usage: check-knowledge NEW_DB PYTHON EMBED_MODEL GENERATION_MODEL SCRIPTS OLLAMA".into());
    };
    if db.exists() { return Err("Fixture database exists.".into()); }
    let mut library = Library::open(db)?;
    let conn = Connection::open(db)?;
    let mut add = |id: &str, sentence: &str| -> Result<(), Box<dyn std::error::Error>> {
        conn.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
            VALUES(?1,?1,0,'ready','synthetic',?1,1000000)", [id])?;
        library.save_local_transcript(id, &serde_json::from_value(json!({
            "language":"en","model":"fixture","modelRevision":"one",
            "segments":[{"startUs":0,"endUs":500000,"text":sentence,"words":[]}]
        }))?)?;
        Ok(())
    };
    add("pilot", "The team agreed to release the internal pilot on Friday. Maya will prepare the release checklist by Thursday.")?;
    let scratch = db.parent().unwrap().join("worker");
    let semantic = LocalSemantic::new(db.clone(), scratch.clone(), Some(EmbeddingSettings {
        python: python.clone(), worker: scripts.join("embed.py"), model: embed.clone(), ollama: ollama.clone(),
    }));
    let answer = LocalKnowledge::new(db.clone(), scratch, Some(AnalysisSettings {
        python: python.clone(), worker: scripts.join("answer.py"), model: generation.clone(), ollama: ollama.clone(),
    }));
    let ask = |question: &str| -> Result<_, Box<dyn std::error::Error>> {
        let hits = semantic.start(question)?.finish()?;
        match answer.start(question, hits)? {
            Some(job) => job.finish(),
            None => Ok(LocalKnowledge::no_answer()),
        }
    };
    let found = ask("When will the internal pilot be released?")?;
    println!("{}", serde_json::to_string_pretty(&found)?);
    assert_eq!(found.status, "answered");
    assert!(found.answer.to_lowercase().contains("friday"));
    assert!(found.evidence.iter().any(|hit| hit.recording_id == "pilot"));
    assert!(found.evidence.iter().all(|hit| hit.recording_id == "pilot"));
    for (id, sentence) in [
        ("lunch", "The finance team ordered soup for lunch on Tuesday."),
        ("design", "The design team selected a turquoise color palette."),
        ("review", "The design review is scheduled for Thursday afternoon."),
        ("testing", "The pilot project will be ready for testing next week."),
    ] {
        add(id, sentence)?;
    }
    let found = ask("When will the internal pilot be released?")?;
    println!("{}", serde_json::to_string_pretty(&found)?);
    assert_eq!(found.status, "answered");
    assert!(found.answer.to_lowercase().contains("friday"));
    assert!(found.evidence.iter().any(|hit| hit.recording_id == "pilot"));
    assert!(found.evidence.iter().all(|hit| hit.recording_id == "pilot"));
    let review = ask("When is the next review?")?;
    println!("{}", serde_json::to_string_pretty(&review)?);
    assert_eq!(review.status, "answered");
    assert!(review.answer.to_lowercase().contains("thursday"));
    assert!(review.evidence.iter().all(|hit| hit.recording_id == "review"));
    let unknown = ask("What is the CEO's passport number?")?;
    println!("{}", serde_json::to_string_pretty(&unknown)?);
    assert_eq!(unknown.status, "insufficient");
    assert!(unknown.evidence.is_empty());
    let question = "When will the internal pilot be released?";
    let hits = semantic.start(question)?.finish()?;
    let stale = answer.start(question, hits)?.unwrap();
    let old = library.preferred_transcript("pilot")?.unwrap();
    library.edit_transcript("pilot", &old.id, &["The internal pilot has been rescheduled to Monday.".into()])?;
    assert!(stale.finish().is_err());
    println!("Actual Q&A: expected answer and exact citation, insufficient evidence abstention, stale citation rejected.");
    Ok(())
}
