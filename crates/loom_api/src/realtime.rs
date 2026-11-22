use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{json, Value};
use tokio::sync::{broadcast, RwLock};

use crate::server::AppState;

/// A plugin's message (`ctx.realtime.publish`): `{ topic, payload,
/// for_users? }`, sent only to sockets that `listen` to the topic.
pub const PLUGIN_EVENT: &str = "plugin_event";
/// Topics one socket may listen to.
const MAX_TOPICS: usize = 100;

/// Shared realtime state — manages broadcast channels per doctype:name.
#[derive(Debug, Clone)]
pub struct RealtimeHub {
    /// Global broadcast for all events (doctype changes, progress, etc.)
    global_tx: broadcast::Sender<RealtimeEvent>,
    /// Per-document subscriptions: "DocType:name" → list of subscriber IDs
    subscriptions: Arc<RwLock<HashMap<String, Vec<u64>>>>,
    next_id: Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Debug, Clone)]
pub struct RealtimeEvent {
    pub event: String,
    pub data: Value,
}

impl RealtimeHub {
    pub fn new() -> Self {
        let (global_tx, _) = broadcast::channel(1024);
        Self {
            global_tx,
            subscriptions: Arc::new(RwLock::new(HashMap::new())),
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }

    /// Publish an event to all connected clients.
    pub fn publish(&self, event: &str, data: Value) {
        let _ = self.global_tx.send(RealtimeEvent {
            event: event.to_string(),
            data,
        });
    }

    /// Publish a document change event.
    pub fn publish_doc_update(&self, doctype: &str, name: &str, action: &str) {
        self.publish(
            "doc_update",
            json!({
                "doctype": doctype,
                "name": name,
                "action": action,
            }),
        );
    }

    /// Subscribe to the global broadcast.
    pub fn subscribe(&self) -> broadcast::Receiver<RealtimeEvent> {
        self.global_tx.subscribe()
    }

    fn next_conn_id(&self) -> u64 {
        self.next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
}

impl Default for RealtimeHub {
    fn default() -> Self {
        Self::new()
    }
}

/// GET /ws — WebSocket upgrade handler. The handshake must carry a
/// session (or API token) and come from the site's own origin.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if !crate::middleware::security::same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    let cookie = headers.get("cookie").and_then(|v| v.to_str().ok());
    let Some((user, roles)) =
        crate::middleware::auth::resolve_user(&state.pool, &state.cache, auth, cookie).await
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.on_upgrade(move |socket| handle_socket(socket, state, user, roles))
}

/// Whether `user` may see `event`: one addressed to people (`for_users`)
/// only if they are among them; document events only for DocTypes the
/// user can read.
async fn visible_to(state: &AppState, user: &str, roles: &[String], event: &RealtimeEvent) -> bool {
    if event.event == PLUGIN_EVENT {
        return plugin_event_for(user, event);
    }
    if let Some(users) = event.data.get("for_users").and_then(|v| v.as_array()) {
        return users.iter().any(|u| u.as_str() == Some(user));
    }
    let Some(doctype) = event.data.get("doctype").and_then(|v| v.as_str()) else {
        return true;
    };
    if user == "Administrator" {
        return true;
    }
    match state.registry.get_meta(doctype).await {
        Ok(meta) => loom_core::perms::check_permission(
            &meta,
            None,
            loom_core::perms::PermType::Read,
            user,
            roles,
        )
        .is_ok(),
        Err(_) => false,
    }
}

/// A plugin's message goes to everyone signed in, or only to `for_users`.
pub fn plugin_event_for(user: &str, event: &RealtimeEvent) -> bool {
    match event.data.get("for_users").and_then(|v| v.as_array()) {
        Some(users) => users.iter().any(|u| u.as_str() == Some(user)),
        None => true,
    }
}

async fn handle_socket(socket: WebSocket, state: AppState, user: String, roles: Vec<String>) {
    let conn_id = state.realtime.next_conn_id();
    tracing::debug!("WebSocket connected: {}", conn_id);

    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.realtime.subscribe();
    let topics: Arc<std::sync::Mutex<std::collections::HashSet<String>>> = Default::default();
    let listening = topics.clone();

    use futures_util::{SinkExt, StreamExt};

    // Spawn a task to forward broadcast events to this client
    let filter_state = state.clone();
    let send_task = tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            if event.event == PLUGIN_EVENT {
                let topic = event
                    .data
                    .get("topic")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if !listening.lock().unwrap().contains(topic) {
                    continue;
                }
            }
            if !visible_to(&filter_state, &user, &roles, &event).await {
                continue;
            }
            let msg = json!({
                "event": event.event,
                "data": event.data,
            });
            if sender.send(Message::Text(msg.to_string())).await.is_err() {
                break;
            }
        }
    });

    // Handle incoming messages from the client
    let hub = state.realtime.clone();
    let recv_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = receiver.next().await {
            match msg {
                Message::Text(text) => {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                        let event = parsed.get("event").and_then(|v| v.as_str()).unwrap_or("");
                        let data = parsed.get("data").cloned().unwrap_or(Value::Null);

                        match event {
                            "subscribe" => {
                                // Client wants to subscribe to a doc: { doctype, name }
                                let key = format!(
                                    "{}:{}",
                                    data.get("doctype").and_then(|v| v.as_str()).unwrap_or(""),
                                    data.get("name").and_then(|v| v.as_str()).unwrap_or("")
                                );
                                hub.subscriptions
                                    .write()
                                    .await
                                    .entry(key)
                                    .or_default()
                                    .push(conn_id);
                            }
                            // A plugin's topic: { topic: "plugin:<namespace>:<topic>" }.
                            "listen" => {
                                if let Some(topic) = data.get("topic").and_then(|v| v.as_str()) {
                                    let mut set = topics.lock().unwrap();
                                    if topic.starts_with("plugin:") && set.len() < MAX_TOPICS {
                                        set.insert(topic.to_string());
                                    }
                                }
                            }
                            "unlisten" => {
                                if let Some(topic) = data.get("topic").and_then(|v| v.as_str()) {
                                    topics.lock().unwrap().remove(topic);
                                }
                            }
                            "unsubscribe" => {
                                let key = format!(
                                    "{}:{}",
                                    data.get("doctype").and_then(|v| v.as_str()).unwrap_or(""),
                                    data.get("name").and_then(|v| v.as_str()).unwrap_or("")
                                );
                                if let Some(subs) = hub.subscriptions.write().await.get_mut(&key) {
                                    subs.retain(|id| *id != conn_id);
                                }
                            }
                            _ => {
                                tracing::debug!("WS received unknown event: {}", event);
                            }
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });

    // Wait for either task to finish (client disconnect)
    tokio::select! {
        _ = send_task => {},
        _ = recv_task => {},
    }

    // Cleanup subscriptions for this connection
    let mut subs = state.realtime.subscriptions.write().await;
    for subscribers in subs.values_mut() {
        subscribers.retain(|id| *id != conn_id);
    }

    tracing::debug!("WebSocket disconnected: {}", conn_id);
}
