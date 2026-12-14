use crate::{storage::{Library, Result, invalid}, transcript::TranscriptView};
use serde::Deserialize;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptFormat { Txt, Srt, Vtt }

impl TranscriptFormat {
    fn extension(self) -> &'static str {
        match self { Self::Txt => "txt", Self::Srt => "srt", Self::Vtt => "vtt" }
    }
}

impl Library {
    pub fn export_transcript(&self, recording: &str, format: TranscriptFormat, folder: &Path) -> Result<PathBuf> {
        let transcript = self.preferred_transcript(recording)?
            .ok_or_else(|| invalid("no saved transcript to export"))?;
        let title: String = self.connection.query_row(
            "SELECT title FROM recordings WHERE id=?1", [recording], |row| row.get(0),
        )?;
        write_export(folder, &title, &format!("r{}", transcript.version), format.extension(), &render(&transcript, format))
    }

    pub fn export_analysis(&self, recording: &str, folder: &Path) -> Result<PathBuf> {
        let analysis = self.preferred_analysis(recording)?.ok_or_else(|| invalid("no saved meeting analysis to export"))?;
        let transcript = self.preferred_transcript(recording)?.ok_or_else(|| invalid("no saved transcript"))?;
        // preferred_analysis only returns a summary whose revision has the same words and timing as this one.
        let title: String = self.connection.query_row(
            "SELECT title FROM recordings WHERE id=?1", [recording], |row| row.get(0),
        )?;
        let mut output = format!("{title}\nMeeting analysis · transcript revision {} · analysis version {}\nModel: {}\nAI-generated claims require review against the cited excerpts.\n", transcript.version, analysis.version, analysis.model);
        for kind in ["summary", "decision", "action", "question", "risk"] {
            let items: Vec<_> = analysis.items.iter().filter(|item| item.kind == kind).collect();
            if items.is_empty() { continue; }
            output.push_str(&format!("\n{}\n", kind.to_uppercase()));
            for item in items {
                output.push_str(&format!("- {} [{}]\n", item.body, item.evidence_status));
                for evidence in &item.evidence {
                    output.push_str(&format!("  [{}–{}] {}\n", timestamp(evidence.start_us / 1000, '.'), timestamp(evidence.end_us / 1000, '.'), evidence.text));
                }
            }
        }
        write_export(folder, &title, &format!("r{}-analysis-{}", transcript.version, analysis.version), "txt", &output)
    }
}

fn write_export(folder: &Path, title: &str, suffix: &str, extension: &str, data: &str) -> Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let base = title.chars().map(|character| {
        if character.is_alphanumeric() || character == '-' || character == '_' {
            character
        } else { '-' }
    }).take(72).collect::<String>();
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "transcript" } else { base };
    let name = format!("{base}-{suffix}");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let pending = folder.join(format!(".export-{}-{stamp}.part", std::process::id()));
    let write_result = (|| -> Result<PathBuf> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&pending)?;
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        for index in 0.. {
            let suffix = if index == 0 { String::new() } else { format!("-{index}") };
            let destination = folder.join(format!("{name}{suffix}.{extension}"));
            match fs::hard_link(&pending, &destination) {
                Ok(()) => return Ok(destination),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!()
    })();
    let _ = fs::remove_file(pending);
    write_result
}

fn render(document: &TranscriptView, format: TranscriptFormat) -> String {
    let mut output = if matches!(format, TranscriptFormat::Vtt) { "WEBVTT\n\n".into() } else { String::new() };
    for (index, segment) in document.segments.iter()
        .filter(|segment| !segment.text.trim().is_empty()).enumerate()
    {
        match format {
            TranscriptFormat::Txt => {
                if let Some(speaker) = &segment.speaker { output.push_str(speaker); output.push_str(": "); }
                output.push_str(segment.text.trim());
                output.push('\n');
            }
            TranscriptFormat::Srt | TranscriptFormat::Vtt => {
                let separator = if matches!(format, TranscriptFormat::Srt) { ',' } else { '.' };
                if matches!(format, TranscriptFormat::Srt) {
                    output.push_str(&format!("{}\n", index + 1));
                }
                let start = segment.start_us / 1000;
                let end = (segment.end_us.saturating_add(999) / 1000).max(start + 1);
                output.push_str(&format!("{} --> {}\n", timestamp(start, separator), timestamp(end, separator)));
                if let Some(speaker) = &segment.speaker { output.push_str(&format!("{}: ", speaker.replace("-->", "→"))); }
                for line in segment.text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    output.push_str(&line.replace("-->", "→"));
                    output.push('\n');
                }
                output.push('\n');
            }
        }
    }
    output
}

fn timestamp(milliseconds: i64, separator: char) -> String {
    let seconds = milliseconds / 1000;
    format!("{:02}:{:02}:{:02}{separator}{:03}", seconds / 3600, (seconds / 60) % 60,
            seconds % 60, milliseconds % 1000)
}

#[cfg(test)]
mod tests {
    use super::{TranscriptFormat, render};
    use crate::transcript::{TranscriptSpan, TranscriptView};

    #[test]
    fn subtitle_timing_and_text_render_at_the_saved_offsets() {
        let document = TranscriptView {
            id: "revision".into(), version: 2, kind: "edited".into(), language: None, model: None,
            segments: vec![TranscriptSpan { start_us: 1_239_043, end_us: 2_500_001, text: "Edited line".into(), speaker: None }],
        };
        assert_eq!(render(&document, TranscriptFormat::Txt), "Edited line\n");
        assert_eq!(render(&document, TranscriptFormat::Srt), "1\n00:00:01,239 --> 00:00:02,501\nEdited line\n\n");
        assert_eq!(render(&document, TranscriptFormat::Vtt), "WEBVTT\n\n00:00:01.239 --> 00:00:02.501\nEdited line\n\n");
    }
}
