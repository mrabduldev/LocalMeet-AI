use localmeet_core::storage::Library;
use std::{error::Error, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [database, id, capture] = args.as_slice() else {
        return Err("usage: project-recording DATABASE RECORDING_ID CAPTURE_DIRECTORY".into());
    };
    let id = id.to_str().ok_or("recording ID must be UTF-8")?;
    let mut library = Library::open(Path::new(database))?;
    let count = library.index_segments(id, Path::new(capture))?;
    println!("Indexed {count} verified live tracks.");
    Ok(())
}
