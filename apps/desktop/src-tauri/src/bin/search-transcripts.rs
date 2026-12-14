use localmeet_core::storage::Library;
use std::{error::Error, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [database, query] = args.as_slice() else {
        return Err("usage: search-transcripts DATABASE QUERY".into());
    };
    let query = query.to_str().ok_or("query must be UTF-8")?;
    let matches = Library::open(Path::new(database))?.search_transcripts(query)?;
    println!("{}", serde_json::to_string_pretty(&matches)?);
    Ok(())
}
