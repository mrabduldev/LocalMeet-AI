use localmeet_core::{storage::Library, transcript::AsrDocument};
use std::{error::Error, fs::File, io::BufReader, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [database, id, transcript] = args.as_slice() else {
        return Err("usage: store-transcript DATABASE RECORDING_ID TRANSCRIPT_JSON".into());
    };
    let recording_id = id.to_str().ok_or("recording ID must be UTF-8")?;
    let document: AsrDocument = serde_json::from_reader(BufReader::new(File::open(transcript)?))?;
    let stored = Library::open(Path::new(database))?.save_local_transcript(recording_id, &document)?;
    println!("{}", serde_json::to_string(&stored)?);
    Ok(())
}
