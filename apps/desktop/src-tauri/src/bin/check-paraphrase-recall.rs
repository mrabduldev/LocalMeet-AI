use localmeet_core::{
    embedding_worker::{EmbeddingSettings, LocalSemantic},
    knowledge::LocalKnowledge,
    storage::Library,
};
use rusqlite::Connection;
use serde_json::json;
use std::{error::Error, path::PathBuf};

// Each pair represents adjacent passages in one synthetic meeting. The array index is the
// evidence key. Check both the recording and timestamp, because the adjacent passage
// deliberately describes a different decision in the same meeting.
const PASSAGES: &[&str] = &[
    "Hotel reimbursement is capped at 180 dollars per night for the sales trip.",
    "Staff may claim the full cost of their train fare by attaching the ticket to an expense report.",
    "Damaged tablets must go back to the supplier within thirty days of delivery.",
    "Unopened headphones can be exchanged at reception until Friday afternoon.",
    "Temporary staff receive read-only dashboard access after their manager signs off.",
    "Permanent employees can edit the dashboard once they finish security training.",
    "The pediatric clinic will move its Saturday appointments to the Elm Street building.",
    "Weekend pharmacy pickup remains at the River Road counter.",
    "To reach the on-call engineer overnight, send a text to the duty phone.",
    "During the day, customers should email the support mailbox to report an outage.",
    "The finance committee postponed the badge rollout because the printing vendor missed its deadline.",
    "The warehouse inventory count was delayed because half the barcode scanners lost power.",
    "New hires will shadow an experienced cashier for their first three shifts.",
    "Every shift leader must count the register before locking the store.",
    "The courtyard rain garden will collect runoff from the school roof.",
    "Drinking fountains in the school playground will use water from the city supply.",
];

const QUESTIONS: &[(&str, usize)] = &[
    ("What is the maximum we can spend on a hotel room each night?", 0),
    ("How do employees get their railway journey paid back?", 1),
    ("How long do we have to return a broken tablet?", 2),
    ("Where can I swap an unused pair of headphones?", 3),
    ("Who signs off on a temp worker viewing the dashboard?", 4),
    ("What do full-time staff need to do before they can make changes to the dashboard?", 5),
    ("Where will children be seen by a doctor on Saturdays?", 6),
    ("Where do I collect a prescription over the weekend?", 7),
    ("How do I contact engineering if something breaks in the middle of the night?", 8),
    ("Where should customers send a daytime service disruption report?", 9),
    ("Why was the launch of the new ID badges put on hold?", 10),
    ("What stopped the team from finishing the stocktake?", 11),
    ("How are newly recruited checkout workers taught the job?", 12),
    ("What does the supervisor have to do with the till at closing time?", 13),
    ("Where does the rain falling on the school building drain to?", 14),
    ("What supplies the water kids drink in the schoolyard?", 15),
];

const UNANSWERABLE: &[&str] = &[
    "Which telescope was used to observe the rings of Saturn?",
    "What is the phone number for the Elm Street clinic?",
    "How much does an unused pair of headphones cost?",
    "What brand of barcode scanners does the warehouse buy?",
];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, python, scripts, embedding, generation, ollama] = args.as_slice() else {
        return Err("usage: check-paraphrase-recall NEW_DB PYTHON AI_SCRIPTS BGE_GGUF QWEN_GGUF OLLAMA".into());
    };
    if db.exists() {
        return Err("Use a new fixture database.".into());
    }
    let mut library = Library::open(db)?;
    let conn = Connection::open(db)?;
    for (meeting, adjacent) in PASSAGES.chunks(2).enumerate() {
        let id = format!("fixture-{meeting}");
        conn.execute(
            "INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
             VALUES(?1,?1,0,'ready','synthetic',?1,20000000)",
            [&id],
        )?;
        let segments: Vec<_> = adjacent.iter().enumerate().map(|(i, text)| {
            json!({"startUs": i * 10000000, "endUs": i * 10000000 + 5000000, "text": text, "words": []})
        }).collect();
        library.save_local_transcript(
            &id,
            &serde_json::from_value(json!({
                "language":"en", "model":"fixture", "modelRevision":"one", "segments":segments
            }))?,
        )?;
    }
    let scratch = db.with_extension("workers");
    let settings = |worker: &str, model: &PathBuf| EmbeddingSettings {
        python: python.clone(),
        worker: scripts.join(worker),
        model: model.clone(),
        ollama: ollama.clone(),
    };
    let search = LocalSemantic::new(db.clone(), scratch.clone(), Some(settings("embed.py", embedding)));
    let answers = LocalKnowledge::new(db.clone(), scratch, Some(settings("answer.py", generation)));
    let mut first = 0;
    let mut top_three = 0;
    for &(question, expected) in QUESTIONS {
        let hits = search.start_scoped(question, None, Some(false))?.finish()?;
        let recording = format!("fixture-{}", expected / 2);
        let time = (expected % 2) as i64 * 10000000;
        let rank = hits.iter().position(|hit| hit.recording_id == recording && hit.start_us == time).map(|i| i + 1);
        first += usize::from(rank == Some(1));
        top_three += usize::from(rank.is_some_and(|i| i <= 3));
        println!("{}", json!({"question":question, "rank":rank, "expectedRecording":recording, "expectedStartUs":time,
            "topResult":hits.first().map(|hit| &hit.text)}));
    }
    // Two answerable controls use the same generation path as the unsupported controls.
    let mut supported = 0;
    let controls = [(4, "manager"), (7, "river road")];
    for &(index, required) in &controls {
        let (question, expected) = QUESTIONS[index];
        let hits = search.start_scoped(question, None, Some(false))?.finish()?;
        let answer = match answers.start(question, hits)? {
            Some(job) => job.finish()?,
            None => LocalKnowledge::no_answer(),
        };
        let recording = format!("fixture-{}", expected / 2);
        let time = (expected % 2) as i64 * 10000000;
        let correct = answer.status == "answered"
            && answer.answer.to_lowercase().contains(required)
            && !answer.evidence.is_empty()
            && answer.evidence.iter().all(|hit| hit.recording_id == recording && hit.start_us == time);
        supported += usize::from(correct);
        println!("{}", json!({"answerable":question, "expectedRecording":recording, "expectedStartUs": time,
                              "requiredAnswer":required, "correct": correct, "answer":answer}));
    }
    let mut abstained = 0;
    for question in UNANSWERABLE {
        let hits = search.start_scoped(question, None, Some(false))?.finish()?;
        let job = answers.start(question, hits)?;
        let generated = job.is_some();
        let answer = match job {
            Some(job) => job.finish()?,
            None => LocalKnowledge::no_answer(),
        };
        abstained += usize::from(answer.status == "insufficient" && answer.evidence.is_empty());
        println!("{}", json!({"unanswerable": question, "calledGenerator": generated, "answer": answer}));
    }
    println!("{}", json!({"queries":QUESTIONS.len(), "top1":first, "top3":top_three,
                          "answerableControls":controls.len(), "correctAnswers":supported,
                          "unanswerableQueries":UNANSWERABLE.len(), "abstained":abstained}));
    if top_three != QUESTIONS.len() || supported != controls.len() || abstained != UNANSWERABLE.len() {
        return Err("Fixture missed a top-three passage, a cited answer, or an abstention.".into());
    }
    Ok(())
}
