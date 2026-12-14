use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use std::io::Write;
use std::process::{Command, Stdio};

const SERVICE: &str = "dev.localmeet.desktop.providers";
const MISSING: i32 = -25300;
const KEYCHAIN_ERROR: &str = "Could not access the macOS Keychain.";
const NETWORK_ERROR: &str = "Could not reach the provider securely. Check your connection.";

#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    OpenAI,
    Gemini,
}

impl Provider {
    fn account(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Gemini => "gemini",
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::OpenAI => "https://api.openai.com/v1/models",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000",
        }
    }

    pub(super) fn key(self) -> Result<Option<Vec<u8>>, &'static str> {
        match get_generic_password(SERVICE, self.account()) {
            Ok(key) => Ok(Some(key)),
            Err(error) if error.code() == MISSING => Ok(None),
            Err(_) => Err(KEYCHAIN_ERROR),
        }
    }
}

pub(super) fn validate(key: &[u8]) -> Result<(), &'static str> {
    if !(1..=1024).contains(&key.len()) || !key.iter().all(u8::is_ascii_graphic) {
        return Err("Enter an API key without spaces or line breaks.");
    }
    Ok(())
}

#[tauri::command]
pub async fn provider_configured(provider: Provider) -> Result<bool, &'static str> {
    key_exists(SERVICE, provider.account())
}

fn key_exists(service: &str, account: &str) -> Result<bool, &'static str> {
    use security_framework::item::{ItemClass, ItemSearchOptions};

    // Meeting and Settings screens need only the entry's presence.
    match ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(service)
        .account(account)
        .load_attributes(true)
        .search()
    {
        Ok(entries) => Ok(!entries.is_empty()),
        Err(error) if error.code() == MISSING => Ok(false),
        Err(_) => Err(KEYCHAIN_ERROR),
    }
}

#[tauri::command]
pub async fn save_provider_key(provider: Provider, key: String) -> Result<(), &'static str> {
    validate(key.as_bytes())?;
    set_generic_password(SERVICE, provider.account(), key.as_bytes()).map_err(|_| KEYCHAIN_ERROR)
}

#[tauri::command]
pub async fn remove_provider_key(provider: Provider) -> Result<(), &'static str> {
    match delete_generic_password(SERVICE, provider.account()) {
        Ok(()) => Ok(()),
        Err(error) if error.code() == MISSING => Ok(()),
        Err(_) => Err(KEYCHAIN_ERROR),
    }
}

fn check_status(code: &[u8]) -> Result<(), &'static str> {
    match code {
        b"200" => Ok(()),
        b"400" | b"401" | b"403" => {
            Err("Access denied. Check the key and model listing permissions.")
        }
        b"429" => Err("Provider rate limit reached. Try again later."),
        _ => Err("The provider did not confirm model list access."),
    }
}

pub(super) fn summary_model(provider: Provider, name: &str) -> bool {
    let safe = name.len() <= 160
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c));
    let family = match provider {
        Provider::Gemini => name.starts_with("gemini-"),
        Provider::OpenAI => ["gpt-4", "gpt-5", "o3", "o4"]
            .iter()
            .any(|prefix| name.starts_with(prefix)),
    };
    safe && family
        && ![
            "audio",
            "image",
            "live",
            "tts",
            "realtime",
            "embedding",
            "robotics",
            "transcribe",
            "search",
            "codex",
            "deep-research",
            "computer-use",
            "video",
            "-pro-preview-tts",
        ]
        .iter()
        .any(|skip| name.contains(skip))
}

fn model_list(provider: Provider, body: &[u8]) -> Result<Vec<String>, &'static str> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "Invalid model list.")?;
    let field = match provider {
        Provider::Gemini => "models",
        Provider::OpenAI => "data",
    };
    let rows = json[field].as_array().ok_or("Missing provider models.")?;
    let mut names: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let name = match provider {
                Provider::Gemini => {
                    if !row["supportedGenerationMethods"]
                        .as_array()?
                        .iter()
                        .any(|m| m == "generateContent")
                    {
                        return None;
                    }
                    row["name"].as_str()?.strip_prefix("models/")?
                }
                Provider::OpenAI => row["id"].as_str()?,
            };
            summary_model(provider, name).then(|| name.to_owned())
        })
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("No supported text models were listed for this key.");
    }
    Ok(names)
}

#[tauri::command]
pub async fn check_provider_access(provider: Provider) -> Result<Vec<String>, &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = provider.key()?.ok_or("Save a key first.")?;
        validate(&key)?;
        let prefix = match provider {
            Provider::OpenAI => "Authorization: Bearer ",
            Provider::Gemini => "x-goog-api-key: ",
        };
        // Read a single header from stdin. Never put the key in arguments, URLs or logs.
        let mut child = Command::new("/usr/bin/curl")
            .env_clear()
            .args([
                "-q",
                "--silent",
                "--proto",
                "=https",
                "--max-time",
                "10",
                "--header",
                "@-",
                "--max-filesize",
                "2097152",
                "--write-out",
                "%{http_code}",
                provider.endpoint(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| NETWORK_ERROR)?;
        let mut input = child.stdin.take().ok_or(NETWORK_ERROR)?;
        let sent = input
            .write_all(prefix.as_bytes())
            .and_then(|_| input.write_all(&key));
        drop(input);
        let output = child.wait_with_output().map_err(|_| NETWORK_ERROR)?;
        if sent.is_err() || !output.status.success() {
            return Err(NETWORK_ERROR);
        }
        let boundary = output.stdout.len().checked_sub(3).ok_or(NETWORK_ERROR)?;
        let (body, code) = output.stdout.split_at(boundary);
        check_status(code)?;
        model_list(provider, body)
    })
    .await
    .map_err(|_| NETWORK_ERROR)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_boundaries() {
        let google=br#"{"models":[{"name":"models/gemini-text","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-tts","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-other","supportedGenerationMethods":["embedContent"]}]}"#;
        assert_eq!(
            model_list(Provider::Gemini, google).unwrap(),
            ["gemini-text"]
        );
        let openai =
            br#"{"data":[{"id":"gpt-4.1-mini"},{"id":"gpt-4o-audio"},{"id":"gpt-5/../x"}]}"#;
        assert_eq!(
            model_list(Provider::OpenAI, openai).unwrap(),
            ["gpt-4.1-mini"]
        );
        assert!(serde_json::from_str::<Provider>(r#""https://example.org""#).is_err());
        for key in [
            "",
            "key\r\nInjected: value",
            "key\nfoo",
            "key with spaces",
            &"a".repeat(1025),
        ] {
            assert!(validate(key.as_bytes()).is_err());
        }
        assert!(validate(b"fixture-key_123").is_ok());
        for status in [b"301", b"400", b"401", b"403", b"429", b"500", b"000"] {
            assert!(check_status(status).is_err());
        }
        assert!(check_status(b"200").is_ok());
    }

    #[test]
    #[ignore = "Uses a temporary macOS Keychain item"]
    fn temporary_keychain_roundtrip() {
        let service = format!("{}.test.{}", SERVICE, std::process::id());
        let account = "fixture";
        assert_eq!(
            get_generic_password(&service, account).unwrap_err().code(),
            MISSING
        );
        set_generic_password(&service, account, b"fixture-one").unwrap();
        let present = key_exists(&service, account);
        let updated = set_generic_password(&service, account, b"fixture-two");
        let value = get_generic_password(&service, account);
        delete_generic_password(&service, account).unwrap();
        assert!(present.unwrap());
        assert!(!key_exists(&service, account).unwrap());
        updated.unwrap();
        assert_eq!(value.unwrap(), b"fixture-two");
        assert_eq!(
            get_generic_password(&service, account).unwrap_err().code(),
            MISSING
        );
    }
}
