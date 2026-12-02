use crate::{
    auth::{Auth, SessionKey},
    sync::BookmarkSync,
    transport::api_error,
    SdkError,
};
use futures_util::{SinkExt, StreamExt};
use reqwest::{header, Client, StatusCode, Upgraded, Version};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{self, Instant},
};
use tokio_tungstenite::{
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::{frame::coding::CloseCode, CloseFrame, Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};
use url::Url;
use uuid::Uuid;

const CHECK_INTERVAL: Duration = Duration::from_secs(60);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(40);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
pub(crate) struct AppState {
    pub foreground: bool,
    pub online: bool,
    pub closed: bool,
    pub scope: Option<Uuid>,
    pub generation: u64,
    pub revision: u64,
}

impl AppState {
    pub fn new(online: bool) -> Self {
        Self {
            foreground: true,
            online,
            closed: false,
            scope: None,
            generation: 0,
            revision: 0,
        }
    }

    pub fn connected(self) -> bool {
        !self.closed && self.online && self.foreground
    }

    pub fn permits(self, scope: Uuid) -> bool {
        self.scope.is_none_or(|active| active == scope)
    }

    pub fn check(self, binding: Binding) -> Result<(), SdkError> {
        if self.closed || self.generation != binding.generation {
            Err(SdkError::Closed)
        } else {
            Ok(())
        }
    }

    pub fn network(self) -> Result<(), SdkError> {
        if self.closed {
            Err(SdkError::Closed)
        } else if self.connected() {
            Ok(())
        } else {
            Err(SdkError::NetworkOffline)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Binding {
    pub session: SessionKey,
    pub generation: u64,
}

impl Binding {
    pub fn new(state: AppState, session: SessionKey) -> Self {
        Self {
            session,
            generation: state.generation,
        }
    }
}

pub(crate) struct Lifecycle {
    app: watch::Sender<AppState>,
    worker: JoinHandle<()>,
}

impl Lifecycle {
    pub fn start(
        app: watch::Sender<AppState>,
        auth: Auth,
        bookmarks: Arc<BookmarkSync>,
        client: Client,
        origin: &Url,
    ) -> Result<Self, SdkError> {
        let url = origin
            .join("/api/v1/ws")
            .map_err(|_| SdkError::InvalidArgument)?;
        let worker = tokio::spawn(run(app.subscribe(), auth, bookmarks, client, url));
        Ok(Self { app, worker })
    }

    pub fn foreground(&self, value: bool) {
        self.change(true, |state| {
            std::mem::replace(&mut state.foreground, value) != value
        });
    }

    pub fn network(&self, value: bool) {
        self.change(false, |state| {
            std::mem::replace(&mut state.online, value) != value
        });
    }

    pub fn bind(&self, scope: Option<Uuid>) {
        self.change(true, |state| {
            std::mem::replace(&mut state.scope, scope) != scope
        });
    }

    fn change(&self, invalidate: bool, change: impl FnOnce(&mut AppState) -> bool) {
        self.app.send_if_modified(|state| {
            if state.closed || !change(state) {
                return false;
            }
            state.revision = state.revision.wrapping_add(1);
            if invalidate {
                state.generation = state.generation.wrapping_add(1);
            }
            true
        });
    }

    pub fn close(&self) {
        self.change(true, |state| {
            state.closed = true;
            true
        });
    }

    pub async fn join(&mut self) -> Result<(), SdkError> {
        (&mut self.worker).await.map_err(|_| SdkError::Internal)
    }
}

impl Drop for Lifecycle {
    fn drop(&mut self) {
        self.close();
    }
}

type Socket = WebSocketStream<Upgraded>;

async fn open_socket(client: &Client, url: Url, token: String) -> Result<Socket, SdkError> {
    let key = generate_key();
    let response = client
        .get(url)
        .version(Version::HTTP_11)
        .bearer_auth(token)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .send()
        .await
        .map_err(crate::transport::network_error)?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(api_error(response).await);
    }
    let headers = response.headers();
    let has_token = |name, value: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|header| header.to_str().ok())
            .any(|header| {
                header
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(value))
            })
    };
    if !has_token(header::CONNECTION, "upgrade")
        || !has_token(header::UPGRADE, "websocket")
        || headers
            .get("sec-websocket-accept")
            .and_then(|value| value.to_str().ok())
            != Some(derive_accept_key(key.as_bytes()).as_str())
        || headers.contains_key("sec-websocket-extensions")
        || headers.contains_key("sec-websocket-protocol")
    {
        return Err(SdkError::Unavailable);
    }

    let upgraded = response
        .upgrade()
        .await
        .map_err(crate::transport::network_error)?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(4096))
        .max_frame_size(Some(4096));
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(limits)).await)
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    BookmarkChanged { scope_id: Uuid, version: i64 },
    SessionRevoked { session_id: Uuid },
}

enum End {
    Inactive,
    Revoked,
    Expired,
    Disconnected,
}

async fn invalidated(
    app: &mut watch::Receiver<AppState>,
    sessions: &mut watch::Receiver<Option<SessionKey>>,
    state: AppState,
    session: SessionKey,
) {
    tokio::select! {
        _ = app.wait_for(|current| !current.connected() || current.revision != state.revision) => {},
        _ = sessions.wait_for(|current| *current != Some(session)) => {},
    }
}

async fn listen(socket: &mut Socket, bookmarks: &Arc<BookmarkSync>, binding: Binding) -> End {
    let mut periodic = time::interval_at(Instant::now() + CHECK_INTERVAL, CHECK_INTERVAL);
    periodic.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let idle = time::sleep(HEARTBEAT_TIMEOUT);
    tokio::pin!(idle);
    loop {
        tokio::select! {
            _ = &mut idle => return End::Disconnected,
            _ = periodic.tick() => bookmarks.compensate(binding, true),
            frame = socket.next() => {
                idle.as_mut().reset(Instant::now() + HEARTBEAT_TIMEOUT);
                match frame {
                    Some(Ok(Message::Text(value))) => match serde_json::from_str(value.as_str()) {
                        Ok(Event::BookmarkChanged { scope_id, version }) if version > 0 => {
                            bookmarks.push_hint(binding, scope_id, version);
                        }
                        Ok(Event::SessionRevoked { session_id }) if session_id == binding.session.session_id => return End::Revoked,
                        _ => {}
                    },
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queues the required Pong when it reads the Ping.
                        if !matches!(time::timeout(Duration::from_secs(3), socket.flush()).await, Ok(Ok(()))) {
                            return End::Disconnected;
                        }
                    }
                    Some(Ok(Message::Close(Some(close)))) if close.code == CloseCode::Policy => {
                        return if close.reason.as_str() == "session revoked" { End::Revoked } else { End::Expired };
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return End::Disconnected,
                    _ => {}
                }
            }
        }
    }
}

async fn run(
    mut app: watch::Receiver<AppState>,
    auth: Auth,
    bookmarks: Arc<BookmarkSync>,
    client: Client,
    url: Url,
) {
    let mut sessions = auth.sessions();
    loop {
        let state = *app.borrow_and_update();
        if state.closed {
            return;
        }
        let session = *sessions.borrow_and_update();
        let Some(session) = session.filter(|_| state.connected()) else {
            tokio::select! {
                result = app.changed() => if result.is_err() { return; },
                result = sessions.changed() => if result.is_err() { return; },
            }
            continue;
        };
        let binding = Binding::new(state, session);
        let mut failures = 0;
        let mut last_fallback: Option<Instant> = None;
        loop {
            let opened = tokio::select! {
                biased;
                _ = invalidated(&mut app, &mut sessions, state, session) => break,
                result = auth.authorized_access(Some(session), |token| open_socket(&client, url.clone(), token)) => result,
            };
            match opened {
                Ok((mut socket, token)) => {
                    // Register first so a change committed during catch-up can still be notified.
                    bookmarks.compensate(binding, true);
                    last_fallback = Some(Instant::now());
                    let opened_at = Instant::now();
                    let end = tokio::select! {
                        biased;
                        _ = invalidated(&mut app, &mut sessions, state, session) => End::Inactive,
                        end = listen(&mut socket, &bookmarks, binding) => end,
                    };
                    match end {
                        End::Inactive => {
                            let _ = time::timeout(
                                CLOSE_TIMEOUT,
                                socket.send(Message::Close(Some(CloseFrame {
                                    code: CloseCode::Normal,
                                    reason: "".into(),
                                }))),
                            )
                            .await;
                            break;
                        }
                        End::Revoked => {
                            let _ = auth.session_revoked(session).await;
                            break;
                        }
                        End::Expired => {
                            tokio::select! {
                                biased;
                                _ = invalidated(&mut app, &mut sessions, state, session) => break,
                                _ = auth.renew_rejected(token) => {}
                            }
                        }
                        End::Disconnected => {}
                    }
                    if opened_at.elapsed() >= HEARTBEAT_TIMEOUT {
                        failures = 0;
                    }
                }
                Err(SdkError::Unauthorized | SdkError::RefreshTokenRevoked | SdkError::Closed) => {
                    if *sessions.borrow() != Some(session) || app.borrow().closed {
                        break;
                    }
                }
                Err(_) => {
                    if last_fallback.is_none_or(|previous| previous.elapsed() >= CHECK_INTERVAL) {
                        // A gateway outage can leave the HTTPS API available.
                        bookmarks
                            .compensate(binding, state.revision != 0 || last_fallback.is_some());
                        last_fallback = Some(Instant::now());
                    }
                }
            }
            let jitter = Uuid::new_v4().as_u128() as u64;
            let delay = backoff(failures, jitter);
            failures = failures.saturating_add(1);
            tokio::select! {
                biased;
                _ = invalidated(&mut app, &mut sessions, state, session) => break,
                _ = time::sleep(delay) => {}
            }
        }
    }
}

fn backoff(failures: u32, entropy: u64) -> Duration {
    let base = (1_u64 << failures.min(6)).min(60) * 1000;
    Duration::from_millis(base + entropy % (base / 5 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grows_to_sixty_seconds_with_bounded_jitter() {
        for (attempt, seconds) in [1, 2, 4, 8, 16, 32, 60, 60, 60].into_iter().enumerate() {
            let base = seconds * 1000;
            assert_eq!(backoff(attempt as u32, 0).as_millis(), base);
            assert_eq!(
                backoff(attempt as u32, (base / 5) as u64).as_millis(),
                base * 6 / 5
            );
        }
    }
}
