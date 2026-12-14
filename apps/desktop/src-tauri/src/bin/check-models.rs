use localmeet_core::models::ModelManager;
use std::{collections::HashMap, path::PathBuf, fs::File};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [config, store] = args.as_slice() else { return Err("usage: check-models RUNTIME_CONFIG_JSON NEW_MODEL_STORE".into()) };
    let configured: HashMap<String, PathBuf> = serde_json::from_reader(File::open(config)?)?;
    let manager = ModelManager::new(store.clone(), &configured);
    for entry in manager.entries() {
        assert!(entry.installed, "Missing {}", entry.name);
        manager.verify_or_install(entry.key, false, &|| Ok(()))?;
        println!("Verified {} ({} bytes)", entry.name, entry.bytes);
    }
    let empty = ModelManager::new(store.clone(), &HashMap::new());
    let key = "LOCALMEET_SPEAKER_MODEL";
    assert!(!empty.entries().iter().find(|model| model.key == key).unwrap().installed);
    assert!(empty.verify_or_install(key, false, &|| Ok(())).is_err());
    assert!(empty.verify_or_install(key, true, &|| Err("cancelled".into())).is_err());
    let installed = empty.verify_or_install(key, true, &|| Ok(()))?;
    assert!(installed.installed && installed.path.starts_with(store));
    println!("Actual managed download and SHA-256 verification passed: {}", installed.name);
    Ok(())
}
