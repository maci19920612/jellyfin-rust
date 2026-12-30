//! What other devices ask this one's player for, on the server's WebSocket.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gloo_events::EventListener;
use gloo_timers::callback::{Interval, Timeout};
use serde::Deserialize;
use wasm_bindgen::JsCast;
use web_sys::{MessageEvent, WebSocket};
use yew::Callback;

/// A paused player listens for this long: as long as the server lists it as playing.
pub const PAUSED_LISTEN_MS: u32 = 15 * 60_000;

/// The server closes a socket it hasn't heard from for 90 s, and asks for a sign every 60 s. A
/// browser may hold back the timers of a hidden page to one a minute.
const KEEP_ALIVE_MS: u32 = 25_000;

const FIRST_RETRY_MS: u32 = 2_000;
const LAST_RETRY_MS: u32 = 30_000;
/// A connection that stood for this long starts the waits over. A server that takes connections
/// only to drop them isn't asked every two seconds.
const STEADY_MS: f64 = 60_000.0;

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

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ServerMessage {
    message_type: String,
    #[serde(default)]
    data: serde_json::Value,
}

/// The command in a message of the server (a `Playstate` message, sent with
/// `POST /Sessions/{id}/Playing/{command}`); none in every other message.
fn playstate_command(message: &str) -> Option<RemoteCommand> {
    let message: ServerMessage = serde_json::from_str(message).ok()?;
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

/// The address of the server's WebSocket for a page at `protocol` and `host`. A browser can't set
/// a header for it, so the token is in the query, as Jellyfin's clients send it; the server's log
/// leaves queries out.
fn socket_url(protocol: &str, host: &str, token: &str) -> String {
    let scheme = if protocol == "https:" { "wss" } else { "ws" };
    format!("{scheme}://{host}/socket?api_key={}", crate::router::encode_param(token))
}

/// The wait before each new try, which doubles up to [`LAST_RETRY_MS`].
struct Retry(u32);

impl Retry {
    fn next(&mut self, stood_ms: f64) -> u32 {
        if stood_ms >= STEADY_MS {
            self.0 = FIRST_RETRY_MS;
        }
        let wait = self.0;
        self.0 = (wait * 2).min(LAST_RETRY_MS);
        wait
    }
}

/// Holds a connection to the server until it is dropped, and makes it again when it breaks.
pub struct CommandListener {
    _inner: Rc<Inner>,
}

struct Inner {
    url: String,
    on_command: Callback<RemoteCommand>,
    connection: RefCell<Option<Connection>>,
    retry: RefCell<Retry>,
    retry_timer: RefCell<Option<Timeout>>,
}

struct Connection {
    socket: WebSocket,
    _listeners: [EventListener; 3],
    _keep_alive: Interval,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.socket.close();
    }
}

impl CommandListener {
    pub fn new(token: &str, on_command: Callback<RemoteCommand>) -> Self {
        let location = gloo_utils::window().location();
        let (protocol, host) =
            (location.protocol().unwrap_or_default(), location.host().unwrap_or_default());
        let inner = Rc::new(Inner {
            url: socket_url(&protocol, &host, token),
            on_command,
            connection: RefCell::default(),
            retry: RefCell::new(Retry(FIRST_RETRY_MS)),
            retry_timer: RefCell::default(),
        });
        inner.connect();
        Self { _inner: inner }
    }
}

impl Inner {
    fn connect(self: &Rc<Self>) {
        self.connection.take();
        let Ok(socket) = WebSocket::new(&self.url) else {
            return self.connect_in(LAST_RETRY_MS);
        };
        let opened_at = Rc::new(Cell::new(None::<f64>));
        // Whether the last keep-alive is still without any answer.
        let unanswered = Rc::new(Cell::new(false));

        let on_open = {
            let opened_at = opened_at.clone();
            EventListener::new(&socket, "open", move |_| opened_at.set(Some(js_sys::Date::now())))
        };
        let on_message = {
            let unanswered = unanswered.clone();
            let on_command = self.on_command.clone();
            EventListener::new(&socket, "message", move |event| {
                unanswered.set(false);
                let text = event.dyn_ref::<MessageEvent>().and_then(|m| m.data().as_string());
                if let Some(command) = text.as_deref().and_then(playstate_command) {
                    on_command.emit(command);
                }
            })
        };
        let on_close = {
            let inner = Rc::downgrade(self);
            let opened_at = opened_at.clone();
            EventListener::new(&socket, "close", move |_| Self::closed(&inner, opened_at.get()))
        };
        let keep_alive = {
            let inner = Rc::downgrade(self);
            let socket = socket.clone();
            Interval::new(KEEP_ALIVE_MS, move || {
                if socket.ready_state() != WebSocket::OPEN {
                    return;
                }
                if unanswered.replace(true) {
                    // The network went without a word, and the browser may take minutes to say so.
                    Self::closed(&inner, opened_at.get());
                    return;
                }
                let _ = socket.send_with_str(r#"{"MessageType":"KeepAlive"}"#);
            })
        };
        *self.connection.borrow_mut() = Some(Connection {
            socket,
            _listeners: [on_open, on_message, on_close],
            _keep_alive: keep_alive,
        });
    }

    fn closed(inner: &Weak<Self>, opened_at: Option<f64>) {
        if let Some(inner) = inner.upgrade() {
            let stood = opened_at.map_or(0.0, |at| js_sys::Date::now() - at);
            let wait = inner.retry.borrow_mut().next(stood);
            inner.connect_in(wait);
        }
    }

    fn connect_in(self: &Rc<Self>, wait_ms: u32) {
        let inner = Rc::downgrade(self);
        let timer = Timeout::new(wait_ms, move || {
            if let Some(inner) = inner.upgrade() {
                inner.connect();
            }
        });
        *self.retry_timer.borrow_mut() = Some(timer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playstate(data: &str) -> Option<RemoteCommand> {
        playstate_command(&format!(r#"{{"MessageType":"Playstate","MessageId":"1","Data":{data}}}"#))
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
        assert_eq!(playstate_command(r#"{"MessageType":"ForceKeepAlive","Data":60}"#), None);
        assert_eq!(playstate_command(r#"{"MessageType":"KeepAlive"}"#), None);
        assert_eq!(playstate_command("nonsense"), None);
    }

    #[test]
    fn the_socket_is_on_the_pages_own_server() {
        assert_eq!(socket_url("http:", "127.0.0.1:8096", "t"), "ws://127.0.0.1:8096/socket?api_key=t");
        assert_eq!(socket_url("https:", "example.org", "t"), "wss://example.org/socket?api_key=t");
    }

    #[test]
    fn a_connection_is_made_again_after_growing_waits() {
        let mut retry = Retry(FIRST_RETRY_MS);
        let waits: Vec<u32> = (0..6).map(|_| retry.next(500.0)).collect();
        assert_eq!(waits, [2_000, 4_000, 8_000, 16_000, 30_000, 30_000]);
        assert_eq!(retry.next(STEADY_MS), 2_000, "it stood for a while");
    }
}
