use localmeet_core::capture::{CapturePhase, CapturePhase::*, Recorder};

#[derive(Clone, Copy)]
pub enum Action {
    Start,
    Pause,
    Resume,
    Stop,
}

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Self::Start => "rec-start",
            Self::Pause => "rec-pause",
            Self::Resume => "rec-resume",
            Self::Stop => "rec-stop",
        }
    }

    pub fn enabled(self, phase: CapturePhase) -> bool {
        match self {
            Self::Start => matches!(phase, Idle | Saved | Recovered | Cancelled | Failed),
            Self::Pause => phase == Recording,
            Self::Resume => phase == Paused,
            Self::Stop => matches!(phase, Recording | Paused | Pausing | Resuming),
        }
    }
}

/// Pause, resume and stop. Starting needs the whole app (other jobs yield to recording), so the tray handles it.
pub fn dispatch(recorder: &Recorder, id: &str) -> Result<(), String> {
    use Action::*;
    match [Pause, Resume, Stop].into_iter().find(|a| a.id() == id) {
        Some(Pause) => recorder.pause(),
        Some(Resume) => recorder.resume(),
        Some(Stop) => recorder.stop(),
        Some(Start) | None => return Ok(()),
    }
    .map(|_| ())
}
