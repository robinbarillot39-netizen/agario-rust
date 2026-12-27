mod game;
mod mdns;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::{Html, IntoResponse},
    routing::get,
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use game::{ClientMsg, GameWorld, ServerMsg};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::{mpsc, watch, Mutex};
use tokio::time::{interval, Duration, MissedTickBehavior};
use tracing::{info, warn};

const INDEX_HTML: &str = include_str!("../static/index.html");
const TICK_HZ: u64 = 30;

struct AppState {
    world: Mutex<GameWorld>,
    clients: Mutex<HashMap<u64, mpsc::UnboundedSender<String>>>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "agario_rust=info,warn".to_string()),
        )
        .init();

    let bind_addr: SocketAddr = std::env::var("BIND_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:80".to_string())
        .parse()
        .expect("BIND_ADDR invalide (ex: 0.0.0.0:80)");

    let mdns_host = std::env::var("MDNS_HOST").unwrap_or_else(|_| "agarob.local".to_string());

    let state = Arc::new(AppState {
        world: Mutex::new(GameWorld::new()),
        clients: Mutex::new(HashMap::new()),
    });

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Spawn built-in RFC 6762 mDNS responder unless explicitly disabled
    let mdns_handle = if !mdns_host.trim().is_empty() && mdns_host != "off" {
        Some(tokio::spawn(mdns::run_mdns_responder(
            mdns_host.clone(),
            shutdown_rx.clone(),
        )))
    } else {
        None
    };

    // Spawn authoritative 30 Hz game loop
    let loop_state = Arc::clone(&state);
    let mut loop_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        let dt = 1.0 / (TICK_HZ as f32);
        let mut ticker = interval(Duration::from_secs_f32(dt));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = loop_shutdown.changed() => {
                    if *loop_shutdown.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let (tick_msg, deaths) = {
                        let mut world = loop_state.world.lock().await;
                        // Skip heavy serialization if nobody is connected
                        if loop_state.clients.lock().await.is_empty() {
                            continue;
                        }
                        world.step(dt)
                    };

                    let tick_json = match serde_json::to_string(&tick_msg) {
                        Ok(s) => s,
                        Err(_) => continue,
                    };

                    let clients = loop_state.clients.lock().await;
                    for tx in clients.values() {
                        let _ = tx.send(tick_json.clone());
                    }
                    for d in deaths {
                        if let Some(tx) = clients.get(&d.player_id) {
                            let dead_msg = ServerMsg::Dead {
                                killer: d.killer,
                                max_mass: d.max_mass,
                                survived_secs: d.survived_secs,
                            };
                            if let Ok(s) = serde_json::to_string(&dead_msg) {
                                let _ = tx.send(s);
                            }
                        }
                    }
                }
            }
        }
    });

    let app = Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/ws", get(ws_handler))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("Impossible d'ecouter sur BIND_ADDR");
    info!("Agarob POC ecoute sur http://{bind_addr} (mDNS: http://{mdns_host})");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown_tx))
        .await
        .expect("Erreur serveur HTTP");

    if let Some(h) = mdns_handle {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }
}

async fn shutdown_signal(tx: watch::Sender<bool>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Arret en cours...");
    let _ = tx.send(true);
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let online = state
        .world
        .lock()
        .await
        .players
        .values()
        .filter(|p| p.alive)
        .count();
    let connected = state.clients.lock().await.len();
    Json(json!({
        "status": "ok",
        "online_players": online,
        "connected_sockets": connected,
        "bots": 0
    }))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let (player_id, init_json) = {
        let mut world = state.world.lock().await;
        let id = world.register_connection();
        let init = world.init_message(id);
        let json = serde_json::to_string(&init).unwrap_or_default();
        (id, json)
    };

    state.clients.lock().await.insert(player_id, tx.clone());
    let _ = tx.send(init_json);

    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(txt) => {
                if let Ok(cmd) = serde_json::from_str::<ClientMsg>(&txt) {
                    let mut world = state.world.lock().await;
                    match cmd {
                        ClientMsg::Join { name } => {
                            info!("Joueur #{player_id} rejoint: {name}");
                            world.spawn_player(player_id, &name);
                        }
                        ClientMsg::Input { x, y } => {
                            world.set_input(player_id, x, y);
                        }
                        ClientMsg::Split => {
                            world.split_player(player_id);
                        }
                        ClientMsg::Eject => {
                            world.eject_mass(player_id);
                        }
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    send_task.abort();
    state.clients.lock().await.remove(&player_id);
    state.world.lock().await.remove_player(player_id);
    warn!("Joueur #{player_id} deconnecte");
}
