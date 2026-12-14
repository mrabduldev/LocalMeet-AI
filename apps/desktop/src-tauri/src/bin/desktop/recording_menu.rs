use localmeet_core::capture::{CapturePhase, CapturePhase::*, Recorder};

#[derive(Clone, Copy)]
pub enum Action {
    Pause,
    Resume,
    Stop,
}

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Self::Pause => "rec-pause",
            Self::Resume => "rec-resume",
            Self::Stop => "rec-stop",
        }
    }

    pub fn enabled(self, phase: CapturePhase) -> bool {
        match self {
            Self::Pause => phase == Recording,
            Self::Resume => phase == Paused,
            Self::Stop => matches!(phase, Recording | Paused | Pausing | Resuming),
        }
    }
}

pub fn dispatch(recorder: &Recorder, id: &str) -> Result<(), String> {
    use Action::*;
    match [Pause, Resume, Stop].into_iter().find(|a| a.id() == id) {
        Some(Pause) => recorder.pause(),
        Some(Resume) => recorder.resume(),
        Some(Stop) => recorder.stop(),
        None => return Ok(()),
    }
    .map(|_| ())
}
