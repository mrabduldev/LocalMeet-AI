use crate::storage::{Result, invalid, sha256_checked};
use serde::Serialize;
use std::{collections::HashMap, fs, path::{Path, PathBuf}, process::{Command, Stdio}, time::{Duration, SystemTime, UNIX_EPOCH}};

struct Artifact {
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

struct Spec {
    key: &'static str,
    name: &'static str,
    folder: &'static str,
    repository: &'static str,
    revision: &'static str,
    directory: bool,
    /// False for gated models: they need the user's own access grant and are installed by a script.
    downloadable: bool,
    files: &'static [Artifact],
}

const SPECS: &[Spec] = &[
    Spec { key: "LOCALMEET_ASR_MODEL", name: "Distil-Whisper Large v3 (English transcription)", folder: "distil-whisper-large-v3", repository: "mlx-community/distil-whisper-large-v3",
        revision: "e1c3c155644be59f8b477c0186719442f7e3fbb0", directory: true, downloadable: true, files: &[
            Artifact { name: "config.json", bytes: 268, sha256: "ee36db379cd5a9aec87c890dc87199e48affac2a5d8f077e1f2b98068a95afd7" },
            Artifact { name: "weights.npz", bytes: 1509130112, sha256: "dacfaf0b80d75c8b217a77a1e1da49d935a17a7581618f4811bd1e94aa7a92d5" },
        ] },
    Spec { key: "LOCALMEET_ASR_MULTILINGUAL_MODEL", name: "Whisper Large v3 (Urdu and other languages)", folder: "whisper-large-v3", repository: "mlx-community/whisper-large-v3-mlx",
        revision: "49e6aa286ad60c14352c404340ded53710378a11", directory: true, downloadable: true, files: &[
            Artifact { name: "config.json", bytes: 269, sha256: "34982ce6ae286095000f82ae9583b3431639e8b092bf60c961f203745e6500e3" },
            Artifact { name: "weights.npz", bytes: 3083520416, sha256: "05ff791ce3630fae47e7c51004e9666204d786246ec07cac6110af768099b40d" },
        ] },
    // Gated (CC BY-NC 4.0, manual approval). scripts/install-urdu-sukhan downloads the Hugging Face checkpoint at this
    // revision with the user's own token, verifies it, converts it to MLX and installs these files.
    Spec { key: "LOCALMEET_ASR_URDU_MODEL", name: "Urdu Sukhan v1 (Urdu transcription)", folder: "urdu-sukhan-asr-v1", repository: "Loudness-ai/urdu-sukhan-asr-v1",
        revision: "f829afb90418c5cf29915f55761485b098a88142", directory: true, downloadable: false, files: &[
            Artifact { name: "config.json", bytes: 269, sha256: "71056db57d52f8f9ba2823265fff4556c991d206f16a60928944e3d9d7cd98a5" },
            Artifact { name: "weights.safetensors", bytes: 1613977694, sha256: "39bcf38ecd9fe65be627edddc3b8c43a944316d0434130f970fc4887ed0b1a7e" },
        ] },
    Spec { key: "LOCALMEET_EMBEDDING_MODEL", name: "BGE small (meaning search)", folder: "bge-small", repository: "unsloth/bge-small-en-v1.5-GGUF",
        revision: "395309658a295cc893b3aa279136ce84f472fc62", directory: false, downloadable: true, files: &[
            Artifact { name: "bge-small-en-v1.5-f16.gguf", bytes: 67582560, sha256: "c5d2302edc429f679642433b9f96dd217799727a06e675abef3b40a79f5e1589" },
        ] },
    Spec { key: "LOCALMEET_GENERATION_MODEL", name: "Qwen 2.5 7B Instruct (summaries)", folder: "qwen2.5-7b", repository: "bartowski/Qwen2.5-7B-Instruct-GGUF",
        revision: "8911e8a47f92bac19d6f5c64a2e2095bd2f7d031", directory: false, downloadable: true, files: &[
            Artifact { name: "Qwen2.5-7B-Instruct-Q4_K_M.gguf", bytes: 4683074240, sha256: "65b8fcd92af6b4fefa935c625d1ac27ea29dcb6ee14589c55a8f115ceaaa1423" },
        ] },
    Spec { key: "LOCALMEET_SPEAKER_MODEL", name: "WeSpeaker (speaker labels)", folder: "wespeaker", repository: "Wespeaker/wespeaker-voxceleb-resnet34-LM",
        revision: "f0c48c298fd835726c27956a5d617bad7115627e", directory: false, downloadable: true, files: &[
            Artifact { name: "voxceleb_resnet34_LM.onnx", bytes: 26530309, sha256: "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068" },
        ] },
];

#[derive(Clone)]
pub struct ModelManager {
    root: PathBuf,
    paths: HashMap<String, PathBuf>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    pub key: &'static str,
    pub name: &'static str,
    pub bytes: u64,
    pub installed: bool,
    pub downloadable: bool,
    pub path: PathBuf,
}

impl Spec {
    fn file_path(&self, model: &Path, artifact: &Artifact) -> PathBuf {
        if self.directory { model.join(artifact.name) } else { model.to_owned() }
    }

    fn managed(&self, root: &Path) -> PathBuf {
        let folder = root.join(self.folder);
        if self.directory { folder } else { folder.join(self.files[0].name) }
    }

    fn installed(&self, path: &Path) -> bool {
        self.files.iter().all(|artifact| self.file_path(path, artifact).metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == artifact.bytes))
    }
}

impl ModelManager {
    pub fn new(root: PathBuf, configured: &HashMap<String, PathBuf>) -> Self {
        let paths = SPECS.iter().map(|spec| {
            let path = configured.get(spec.key).filter(|path| spec.installed(path)).cloned().unwrap_or_else(|| spec.managed(&root));
            (spec.key.into(), path)
        }).collect();
        Self { root, paths }
    }

    pub fn path(&self, key: &str) -> Option<PathBuf> { self.paths.get(key).cloned() }

    pub fn entries(&self) -> Vec<ModelEntry> {
        SPECS.iter().map(|spec| {
            let path = self.paths[spec.key].clone();
            ModelEntry { key: spec.key, name: spec.name, bytes: spec.files.iter().map(|f| f.bytes).sum(),
                installed: spec.installed(&path), downloadable: spec.downloadable, path }
        }).collect()
    }

    pub fn verify_or_install(&self, key: &str, install: bool, check: &impl Fn() -> Result<()>) -> Result<ModelEntry> {
        let spec = SPECS.iter().find(|spec| spec.key == key).ok_or_else(|| invalid("Unknown model."))?;
        let model = &self.paths[key];
        let managed = spec.managed(&self.root);
        for artifact in spec.files {
            let path = spec.file_path(model, artifact);
            check()?;
            if !path.exists() {
                if !install || model != &managed { return Err(invalid("Model artifact is missing.")); }
                if !spec.downloadable {
                    return Err(invalid("This model is gated. Install it with scripts/install-urdu-sukhan after Loudness.ai approves your access."));
                }
                self.download(spec, artifact, &path, check)?;
            }
            if fs::metadata(&path)?.len() != artifact.bytes || sha256_checked(&path, check)? != artifact.sha256 {
                return Err(invalid("The model artifact failed SHA-256 verification."));
            }
        }
        Ok(ModelEntry { key: spec.key, name: spec.name, bytes: spec.files.iter().map(|f| f.bytes).sum(),
            installed: true, downloadable: spec.downloadable, path: model.clone() })
    }

    fn download(&self, spec: &Spec, artifact: &Artifact, path: &Path, check: &impl Fn() -> Result<()>) -> Result<()> {
        let parent = path.parent().ok_or_else(|| invalid("Missing model folder."))?;
        fs::create_dir_all(parent)?;
        if !parent.canonicalize()?.starts_with(self.root.canonicalize()?) { return Err(invalid("Managed model path escapes its store.")); }
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let partial = parent.join(format!(".download-{}-{stamp}.part", std::process::id()));
        let url = format!("https://huggingface.co/{}/resolve/{}/{}", spec.repository, spec.revision, artifact.name);
        let result = (|| {
            let mut child = Command::new("/usr/bin/curl").args(["-q", "--fail", "--silent", "--show-error", "--location",
                "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "15", "--max-time", "1800",
                "--max-filesize", &artifact.bytes.to_string(), "--retry", "2", "--output"])
                .arg(&partial).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
            loop {
                if let Err(error) = check() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
                if let Some(status) = child.try_wait()? {
                    if !status.success() { return Err(invalid("Model download failed. Retry when connected.")); }
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            if fs::metadata(&partial)?.len() != artifact.bytes || sha256_checked(&partial, check)? != artifact.sha256 {
                return Err(invalid("Downloaded model checksum failed."));
            }
            check()?;
            fs::hard_link(&partial, path)?;
            Ok(())
        })();
        let _ = fs::remove_file(&partial);
        result
    }
}
