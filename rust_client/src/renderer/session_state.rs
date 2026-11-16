//! Explicit top-level state transitions for multiplayer session replacement.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationState {
    Title,
    ServerList,
    Connecting,
    Playing,
    Disconnecting,
    Error,
}

impl ApplicationState {
    pub fn can_transition(self, next: Self) -> bool {
        use ApplicationState::*;
        matches!(
            (self, next),
            (Title, ServerList | Connecting)
                | (ServerList, Title | Connecting | Disconnecting)
                | (Connecting, Playing | ServerList | Error | Disconnecting)
                | (Playing, ServerList | Connecting | Disconnecting)
                | (Disconnecting, Title | ServerList | Error)
                | (Error, Title | ServerList | Connecting | Disconnecting)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ApplicationState as State;

    #[test]
    fn connection_lifecycle_accepts_success_cancel_failure_and_disconnect_paths() {
        assert!(State::Title.can_transition(State::ServerList));
        assert!(State::ServerList.can_transition(State::Connecting));
        assert!(State::Connecting.can_transition(State::Playing));
        assert!(State::Connecting.can_transition(State::Error));
        assert!(State::Error.can_transition(State::Connecting));
        assert!(State::Connecting.can_transition(State::ServerList));
        assert!(State::Playing.can_transition(State::Disconnecting));
        assert!(State::Disconnecting.can_transition(State::ServerList));
    }

    #[test]
    fn lifecycle_rejects_impossible_or_stale_transitions() {
        assert!(!State::Title.can_transition(State::Playing));
        assert!(!State::Connecting.can_transition(State::Title));
        assert!(!State::Disconnecting.can_transition(State::Playing));
        assert!(State::Playing.can_transition(State::Connecting));
        assert!(!State::Playing.can_transition(State::Error));
    }
}
