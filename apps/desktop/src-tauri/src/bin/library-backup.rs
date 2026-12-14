use localmeet_core::{backup::{SpacePolicy, restore_backup_with_policy}, storage::Library};
use std::{error::Error, path::PathBuf};

const USAGE: &str = "usage: library-backup export LIBRARY_DB NEW_FOLDER | restore BACKUP_FOLDER NEW_FOLDER [--reserve-bytes N]";

fn main() -> Result<(), Box<dyn Error>> {
    let mut args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let mut space = SpacePolicy::default();
    // Test-only override for disposable volumes; production always keeps the default reserve.
    if let Some(position) = args.iter().position(|arg| arg.as_os_str() == "--reserve-bytes") {
        let value = args.get(position + 1).and_then(|value| value.to_str()).ok_or(USAGE)?;
        space.reserve_bytes = value.parse()?;
        args.drain(position..=position + 1);
    }
    let [operation, source, destination] = args.as_slice() else { return Err(USAGE.into()) };
    let report = match operation.to_str() {
        Some("export") => {
            if !source.is_file() { return Err("Library database does not exist.".into()); }
            Library::open(source)?.backup_to_with_policy(destination, space, || Ok(()))?
        }
        Some("restore") => restore_backup_with_policy(source, destination, space, || Ok(()))?,
        _ => return Err("Unknown backup operation.".into()),
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
