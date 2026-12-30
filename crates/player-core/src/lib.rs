//! Player state machine — the pure, IO-free playback-truth model.
//!
//! The UI NEVER owns playback state (charter §23, FR-A6): the engine owns a
//! `PlayerState` and reports snapshots; the UI renders and issues commands.
//! This crate defines the state vocabulary and legal transitions; the audio
//! engine (crates/media) is the only mutator.

pub mod queue;

use std::fmt;

/// Playback states exercised by the spike (PRODUCT_SPEC FR-A3/A4, V1 plan §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerState {
    /// No track loaded.
    Idle,
    /// A track is being opened/probed/decoded.
    Loading,
    /// Playing audibly.
    Playing,
    /// Loaded and suspended; position preserved.
    Paused,
    /// Track reached its end naturally (distinct from stopped-by-user).
    Ended,
    /// A controlled failure (corrupt file, decode error, device error).
    Error(String),
}

/// Commands the UI may issue. The engine maps these to transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerCommand {
    Load,
    Play,
    Pause,
    Resume,
    /// Position in milliseconds.
    Seek(u64),
    Stop,
}

/// Illegal transition attempts are named errors so the engine can ignore
/// (or surface) them without corrupting state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionError {
    InvalidForState {
        state: &'static str,
        command: &'static str,
    },
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransitionError::InvalidForState { state, command } => {
                write!(f, "command {command} is invalid in state {state}")
            }
        }
    }
}

impl std::error::Error for TransitionError {}

/// The pure transition table. `Ended`/`Error` return to active states only
/// via an explicit `Load` (or `Play` to replay) — no implicit restarts.
pub fn transition(
    state: &PlayerState,
    command: &PlayerCommand,
) -> Result<PlayerState, TransitionError> {
    use PlayerCommand as C;
    use PlayerState as S;
    let invalid = || TransitionError::InvalidForState {
        state: state_name(state),
        command: command_name(command),
    };
    match (state, command) {
        (S::Idle, C::Load)
        | (S::Ended, C::Load)
        | (S::Error(_), C::Load)
        | (S::Playing, C::Load)
        | (S::Paused, C::Load) => Ok(S::Loading),
        (S::Loading, C::Play) => Ok(S::Playing),
        (S::Paused, C::Play) | (S::Ended, C::Play) => Ok(S::Playing),
        (S::Playing, C::Pause) => Ok(S::Paused),
        (S::Paused, C::Resume) => Ok(S::Playing),
        (S::Playing, C::Seek(_)) | (S::Paused, C::Seek(_)) => Ok(state.clone()),
        (S::Playing, C::Stop)
        | (S::Paused, C::Stop)
        | (S::Ended, C::Stop)
        | (S::Error(_), C::Stop) => Ok(S::Idle),
        _ => Err(invalid()),
    }
}

pub fn state_name(state: &PlayerState) -> &'static str {
    match state {
        PlayerState::Idle => "Idle",
        PlayerState::Loading => "Loading",
        PlayerState::Playing => "Playing",
        PlayerState::Paused => "Paused",
        PlayerState::Ended => "Ended",
        PlayerState::Error(_) => "Error",
    }
}

fn command_name(command: &PlayerCommand) -> &'static str {
    match command {
        PlayerCommand::Load => "Load",
        PlayerCommand::Play => "Play",
        PlayerCommand::Pause => "Pause",
        PlayerCommand::Resume => "Resume",
        PlayerCommand::Seek(_) => "Seek",
        PlayerCommand::Stop => "Stop",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(state: &PlayerState, command: PlayerCommand) -> PlayerState {
        transition(state, &command).expect("legal transition")
    }

    #[test]
    fn load_then_play_reaches_playing() {
        let s = t(&PlayerState::Idle, PlayerCommand::Load);
        assert_eq!(s, PlayerState::Loading);
        assert_eq!(t(&s, PlayerCommand::Play), PlayerState::Playing);
    }

    #[test]
    fn pause_resume_roundtrip() {
        let paused = t(&PlayerState::Playing, PlayerCommand::Pause);
        assert_eq!(paused, PlayerState::Paused);
        assert_eq!(t(&paused, PlayerCommand::Resume), PlayerState::Playing);
    }

    #[test]
    fn seek_is_legal_only_while_playing_or_paused() {
        assert_eq!(
            t(&PlayerState::Playing, PlayerCommand::Seek(1000)),
            PlayerState::Playing
        );
        assert_eq!(
            t(&PlayerState::Paused, PlayerCommand::Seek(1000)),
            PlayerState::Paused
        );
        assert!(transition(&PlayerState::Idle, &PlayerCommand::Seek(0)).is_err());
        assert!(transition(&PlayerState::Ended, &PlayerCommand::Seek(0)).is_err());
    }

    #[test]
    fn eof_replay_and_error_recovery() {
        assert_eq!(
            t(&PlayerState::Ended, PlayerCommand::Play),
            PlayerState::Playing
        );
        assert_eq!(
            t(&PlayerState::Error("x".into()), PlayerCommand::Load),
            PlayerState::Loading
        );
        assert!(transition(&PlayerState::Error("x".into()), &PlayerCommand::Play).is_err());
    }

    #[test]
    fn invalid_transitions_are_named_not_panics() {
        let err =
            transition(&PlayerState::Idle, &PlayerCommand::Pause).expect_err("pause with no track");
        assert_eq!(
            err,
            TransitionError::InvalidForState {
                state: "Idle",
                command: "Pause"
            }
        );
        assert!(transition(&PlayerState::Loading, &PlayerCommand::Pause).is_err());
        assert!(transition(&PlayerState::Ended, &PlayerCommand::Pause).is_err());
    }

    #[test]
    fn stop_returns_to_idle_from_every_active_state() {
        for state in [
            PlayerState::Playing,
            PlayerState::Paused,
            PlayerState::Ended,
            PlayerState::Error("e".into()),
        ] {
            assert_eq!(t(&state, PlayerCommand::Stop), PlayerState::Idle);
        }
    }
}
