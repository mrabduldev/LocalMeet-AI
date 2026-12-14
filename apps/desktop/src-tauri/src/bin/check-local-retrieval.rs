use localmeet_core::storage::Library;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;
use std::{error::Error, fs::File, io::BufReader, path::Path};

#[derive(Deserialize)]
struct Fixture {
    model: String,
    fingerprint: String,
    query: Vec<f32>,
    passages: Vec<String>,
    vectors: Vec<Vec<f32>>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [database, fixture] = args.as_slice() else {
        return Err("usage: check-local-retrieval NEW_DATABASE GENERATED_EMBEDDING_FIXTURE_JSON".into());
    };
    let database = Path::new(database);
    if database.exists() { return Err("test database already exists".into()); }
    let fixture: Fixture = serde_json::from_reader(BufReader::new(File::open(fixture)?))?;
    let mut library = Library::open(database)?;
    let test = Connection::open(database)?;
    for (index, passage) in fixture.passages.iter().enumerate() {
        let id = format!("synthetic-{index}");
        test.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
                      VALUES(?1,?1,0,'ready','synthetic',?1,1000000)", [&id])?;
        let document = serde_json::from_value(json!({
            "language":"en","model":"fixture","modelRevision":"one",
            "segments":[{"startUs":0,"endUs":500000,"text":passage,"words":[]}]
        }))?;
        library.save_local_transcript(&id, &document)?;
    }
    let mut query = test.prepare("SELECT id FROM transcript_segments ORDER BY id")?;
    let segments = query.query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let batch: Vec<_> = segments.into_iter().zip(fixture.vectors).collect();
    library.store_embedding_batch(&fixture.model, &fixture.fingerprint, &batch)?;
    library.store_embedding_batch(&fixture.model, &fixture.fingerprint, &batch)?;
    let matches = library.semantic_search(&fixture.model, &fixture.fingerprint, &fixture.query)?;
    if matches.len() != fixture.passages.len() || matches[0].recording_id != "synthetic-0" {
        return Err("semantic search did not return the expected top passage".into());
    }
    let original = library.preferred_transcript("synthetic-0")?.unwrap();
    library.edit_transcript("synthetic-0", &original.id, &["Edited notes await fresh indexing.".into()])?;
    if library.semantic_search(&fixture.model, &fixture.fingerprint, &fixture.query)?
        .iter().any(|hit| hit.recording_id == "synthetic-0")
    {
        return Err("the vector search returned a superseded transcript".into());
    }
    println!("Persisted {} local vectors; ranked the expected recording first; excluded the superseded transcript.", batch.len());
    Ok(())
}
