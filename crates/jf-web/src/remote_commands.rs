//! What other devices ask this one's player for, on the server's WebSocket.

use yew::Callback;

use crate::server_socket::{ServerMessage, ServerSocket, SocketEvent};

/// A paused player listens for this long: as long as the server lists it as playing.
pub const PAUSED_LISTEN_MS: u32 = 15 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RemoteCommand {
    Stop,
    Pause,
    Unpause,
    PlayPause,
    Next,
    Previous,
    /// To this many seconds.
    Seek(f64),
    Rewind,
    FastForward,
}

/// The command in a message of the server (a `Playstate` message, sent with
/// `POST /Sessions/{id}/Playing/{command}`); none in every other message.
fn playstate_command(message: &ServerMessage) -> Option<RemoteCommand> {
    if message.message_type != "Playstate" {
        return None;
    }
    Some(match message.data["Command"].as_str()? {
        "Stop" => RemoteCommand::Stop,
        "Pause" => RemoteCommand::Pause,
        "Unpause" => RemoteCommand::Unpause,
        "PlayPause" => RemoteCommand::PlayPause,
        "NextTrack" => RemoteCommand::Next,
        "PreviousTrack" => RemoteCommand::Previous,
        "Seek" => {
            let ticks = message.data["SeekPositionTicks"].as_i64()?.max(0);
            RemoteCommand::Seek(ticks as f64 / crate::playback_reports::TICKS_PER_SEC)
        }
        "Rewind" => RemoteCommand::Rewind,
        "FastForward" => RemoteCommand::FastForward,
        _ => return None,
    })
}

/// Listens for commands to this browser's session until it is dropped.
pub struct CommandListener {
    _socket: ServerSocket,
}

impl CommandListener {
    pub fn new(token: &str, on_command: Callback<RemoteCommand>) -> Self {
        let on_event = Callback::from(move |event| {
            if let SocketEvent::Message(message) = event
                && let Some(command) = playstate_command(&message)
            {
                on_command.emit(command);
            }
        });
        Self { _socket: ServerSocket::new(token, None, on_event) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(message: &str) -> Option<RemoteCommand> {
        playstate_command(&serde_json::from_str(message).unwrap())
    }

    fn playstate(data: &str) -> Option<RemoteCommand> {
        command(&format!(r#"{{"MessageType":"Playstate","MessageId":"1","Data":{data}}}"#))
    }

    #[test]
    fn commands_are_read_from_playstate_messages() {
        assert_eq!(playstate(r#"{"Command":"Stop"}"#), Some(RemoteCommand::Stop));
        assert_eq!(playstate(r#"{"Command":"Pause","ControllingUserId":"u"}"#), Some(RemoteCommand::Pause));
        assert_eq!(playstate(r#"{"Command":"NextTrack"}"#), Some(RemoteCommand::Next));
        assert_eq!(
            playstate(r#"{"Command":"Seek","SeekPositionTicks":615000000}"#),
            Some(RemoteCommand::Seek(61.5))
        );
        assert_eq!(playstate(r#"{"Command":"Seek","SeekPositionTicks":-5}"#), Some(RemoteCommand::Seek(0.0)));
    }

    #[test]
    fn other_messages_are_no_commands() {
        assert_eq!(playstate(r#"{"Command":"Seek"}"#), None);
        assert_eq!(playstate(r#"{"Command":"Explode"}"#), None);
        assert_eq!(playstate("null"), None);
        assert_eq!(command(r#"{"MessageType":"ForceKeepAlive","Data":60}"#), None);
        assert_eq!(command(r#"{"MessageType":"KeepAlive"}"#), None);
    }
}
