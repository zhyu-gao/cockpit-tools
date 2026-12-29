use aes_gcm::{
    aead::{consts::U12, Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use ring::{
    agreement,
    hkdf::{self, KeyType},
    rand::SystemRandom,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tauri::async_runtime::JoinHandle;
use tokio::{
    sync::watch,
    time::{interval, timeout},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use url::Url;

const CONFIG_FILE: &str = "codex_remote_control.json";
const PROTOCOL_VERSION: u64 = 1;
const DEFAULT_INSTANCE_ID: &str = "__default__";
const REMOTE_SCRIPT: &str = include_str!("codex_remote_control.js");
const INTERACTIONS_SCRIPT: &str = include_str!("codex_remote_interactions.js");
const SESSION_RPC: &str = include_str!("codex_app_enhancements/session_rpc.js");
const NAVIGATION_SCRIPT: &str = include_str!("codex_app_enhancements/session_navigation.js");
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(20);
const AGENT_VERSION: &str = "2.1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteControlConfig {
    pub enabled: bool,
    pub url: String,
    pub device_id: String,
    pub pc_name: String,
    pub token: String,
    pub fixed_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_token: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteControlState {
    pub configured: bool,
    pub enabled: bool,
    pub connected: bool,
    pub authenticated: bool,
    pub bound: bool,
    pub url: Option<String>,
    pub device_id: Option<String>,
    pub pc_name: Option<String>,
    pub fixed_code: Option<String>,
    pub instance_id: String,
    pub last_error: Option<String>,
}

#[derive(Debug, Default)]
struct RuntimeStatus {
    connected: bool,
    authenticated: bool,
    bound: bool,
    last_error: Option<String>,
}

struct Runtime {
    status: Arc<Mutex<RuntimeStatus>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

static RUNTIME: LazyLock<Mutex<Option<Runtime>>> = LazyLock::new(|| Mutex::new(None));

struct RemoteLink {
    cipher: Cipher,
    session_id: Option<String>,
    last_snapshot_hash: Option<String>,
}

struct Cipher {
    outbound: Aes256Gcm,
    inbound: Aes256Gcm,
    peer: String,
    sent: u64,
    received: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PhoneCommand {
    version: u64,
    #[serde(rename = "type")]
    message_type: String,
    command_id: String,
    action: String,
    device_id: String,
    instance_id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    queue_id: Option<String>,
    #[serde(default)]
    prompt_id: Option<String>,
    #[serde(default)]
    decision: Option<String>,
    #[serde(default)]
    answers: Option<Vec<String>>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    access: Option<String>,
    #[serde(default)]
    images: Option<Vec<String>>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    params: Option<Value>,
}

struct HkdfLength;

impl KeyType for HkdfLength {
    fn len(&self) -> usize {
        32
    }
}

pub fn default_instance_id() -> &'static str {
    DEFAULT_INSTANCE_ID
}

fn config_path() -> PathBuf {
    super::config::get_shared_dir().join(CONFIG_FILE)
}

fn read_config() -> Result<Option<RemoteControlConfig>, String> {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content)
            .map(Some)
            .map_err(|error| format!("读取 Codex 远程控制配置失败: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取 Codex 远程控制配置失败: {error}")),
    }
}

fn write_config(config: &RemoteControlConfig) -> Result<(), String> {
    let content = serde_json::to_string_pretty(config)
        .map_err(|error| format!("序列化 Codex 远程控制配置失败: {error}"))?;
    super::atomic_write::write_secret_string_atomic(&config_path(), &content)
        .map_err(|error| format!("保存 Codex 远程控制配置失败: {error}"))
}

fn normalize_gateway_url(raw: &str) -> Result<String, String> {
    let mut url = Url::parse(raw.trim()).map_err(|_| "远程网关地址无效".to_string())?;
    let local_http =
        matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1")) && url.scheme() == "http";
    if url.scheme() != "https" && !local_http {
        return Err("公网远程网关必须使用 HTTPS".into());
    }
    if url.username() != ""
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("远程网关地址不能包含账号、密码、查询参数或片段".into());
    }
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() {
        return Err("远程网关地址应填写根地址".into());
    }
    url.set_path("");
    Ok(url.to_string().trim_end_matches('/').to_string())
}

fn random_base64(bytes: usize) -> String {
    let mut value = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

fn default_pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Cockpit".to_string())
}

fn generate_fixed_code() -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|byte| ALPHABET[(byte & 31) as usize] as char)
        .collect::<String>()
        .as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).to_string())
        .collect::<Vec<_>>()
        .join("-")
}

fn code_offer(code: &str) -> Result<String, String> {
    const ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let normalized = code.trim().to_ascii_uppercase().replace([' ', '-'], "");
    if normalized.len() != 16 || !normalized.chars().all(|value| ALPHABET.contains(value)) {
        return Err("固定码格式无效".into());
    }
    let proof = Sha256::digest(format!("codex-bind-v1:{normalized}").as_bytes());
    let code_proof = URL_SAFE_NO_PAD.encode(proof);
    let digest = Sha256::digest(code_proof.as_bytes());
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn state_from(
    config: Option<&RemoteControlConfig>,
    runtime: Option<&RuntimeStatus>,
) -> RemoteControlState {
    RemoteControlState {
        configured: config.is_some(),
        enabled: config.is_some_and(|value| value.enabled),
        connected: runtime.is_some_and(|value| value.connected),
        authenticated: runtime.is_some_and(|value| value.authenticated),
        bound: runtime.is_some_and(|value| value.bound),
        url: config.map(|value| value.url.clone()),
        device_id: config.map(|value| value.device_id.clone()),
        pc_name: config.map(|value| value.pc_name.clone()),
        fixed_code: config.map(|value| value.fixed_code.clone()),
        instance_id: DEFAULT_INSTANCE_ID.to_string(),
        last_error: runtime.and_then(|value| value.last_error.clone()),
    }
}

fn runtime_status() -> Option<Arc<Mutex<RuntimeStatus>>> {
    RUNTIME
        .lock()
        .ok()
        .and_then(|runtime| runtime.as_ref().map(|value| value.status.clone()))
}

pub fn get_state() -> Result<RemoteControlState, String> {
    let config = read_config()?;
    let mut state = state_from(config.as_ref(), None);
    if let Some(status) = runtime_status() {
        if let Ok(status) = status.lock() {
            state.connected = status.connected;
            state.authenticated = status.authenticated;
            state.bound = status.bound;
            state.last_error = status.last_error.clone();
        }
    }
    Ok(state)
}

pub async fn save_config(
    url: String,
    pc_name: Option<String>,
    enabled: bool,
) -> Result<RemoteControlState, String> {
    let normalized_url = normalize_gateway_url(&url)?;
    let existing = read_config()?;
    let pc_name = pc_name
        .and_then(|value| (!value.trim().is_empty()).then(|| value.trim().to_string()))
        .or_else(|| existing.as_ref().map(|value| value.pc_name.clone()))
        .unwrap_or_else(default_pc_name);
    if pc_name.encode_utf16().count() > 80 {
        return Err("电脑名称不能超过 80 个字符".into());
    }
    let config = RemoteControlConfig {
        enabled,
        url: normalized_url,
        device_id: existing
            .as_ref()
            .map(|value| value.device_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        pc_name,
        token: existing
            .as_ref()
            .map(|value| value.token.clone())
            .unwrap_or_else(|| random_base64(32)),
        fixed_code: existing
            .as_ref()
            .map(|value| value.fixed_code.clone())
            .unwrap_or_else(generate_fixed_code),
        previous_token: existing.and_then(|value| value.previous_token),
    };
    write_config(&config)?;
    if config.enabled {
        start(config).await?;
    } else {
        stop().await;
    }
    get_state()
}

pub async fn set_enabled(enabled: bool) -> Result<RemoteControlState, String> {
    let mut config = read_config()?.ok_or("尚未配置 Codex 远程控制")?;
    config.enabled = enabled;
    write_config(&config)?;
    if enabled {
        start(config).await?;
    } else {
        stop().await;
    }
    get_state()
}

pub async fn reset_pairing() -> Result<RemoteControlState, String> {
    let mut config = read_config()?.ok_or("尚未配置 Codex 远程控制")?;
    if config.previous_token.is_some() {
        return Err("上次重置还未同步，请先启动 Agent 并连接网关".into());
    }
    config.previous_token = Some(config.token.clone());
    config.token = random_base64(32);
    config.fixed_code = generate_fixed_code();
    write_config(&config)?;
    if config.enabled {
        start(config).await?;
    }
    get_state()
}

pub async fn restore() {
    match read_config() {
        Ok(Some(config)) if config.enabled => {
            if let Err(error) = start(config).await {
                crate::modules::logger::log_warn(&format!("[Codex Remote] 启动失败: {error}"));
            }
        }
        Ok(_) => {}
        Err(error) => {
            crate::modules::logger::log_warn(&format!("[Codex Remote] 读取配置失败: {error}"))
        }
    }
}

pub async fn stop() {
    let runtime = RUNTIME.lock().ok().and_then(|mut value| value.take());
    if let Some(runtime) = runtime {
        let _ = runtime.stop.send(true);
        runtime.task.abort();
    }
}

async fn start(config: RemoteControlConfig) -> Result<(), String> {
    stop().await;
    let status = Arc::new(Mutex::new(RuntimeStatus::default()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let task_status = status.clone();
    let task = tauri::async_runtime::spawn(async move {
        run_agent(config, task_status, stop_rx).await;
    });
    let mut runtime = RUNTIME.lock().map_err(|_| "Codex 远程控制运行态锁已损坏")?;
    *runtime = Some(Runtime {
        status,
        stop: stop_tx,
        task,
    });
    Ok(())
}

async fn run_agent(
    config: RemoteControlConfig,
    status: Arc<Mutex<RuntimeStatus>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    loop {
        if *stop_rx.borrow() {
            return;
        }
        if let Ok(mut value) = status.lock() {
            value.connected = false;
            value.authenticated = false;
            value.bound = false;
            value.last_error = None;
        }
        match connect_once(&config, &status, &mut stop_rx).await {
            Ok(()) if *stop_rx.borrow() => return,
            Ok(()) => {}
            Err(error) => {
                if let Ok(mut value) = status.lock() {
                    value.last_error = Some(error.clone());
                }
                crate::modules::logger::log_warn(&format!("[Codex Remote] {error}"));
            }
        }
        tokio::select! {
            _ = stop_rx.changed() => return,
            _ = tokio::time::sleep(RECONNECT_DELAY) => {}
        }
    }
}

async fn connect_once(
    config: &RemoteControlConfig,
    status: &Arc<Mutex<RuntimeStatus>>,
    stop_rx: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut endpoint = Url::parse(&config.url).map_err(|_| "远程网关地址无效".to_string())?;
    endpoint.set_path("/ws");
    let websocket_scheme = if endpoint.scheme() == "https" {
        "wss"
    } else {
        "ws"
    };
    endpoint
        .set_scheme(websocket_scheme)
        .map_err(|_| "远程网关地址无效".to_string())?;
    endpoint.query_pairs_mut().append_pair("role", "agent");
    let offer = code_offer(&config.fixed_code)?;
    let (mut socket, _) = timeout(CONNECT_TIMEOUT, connect_async(endpoint.as_str()))
        .await
        .map_err(|_| "连接远程网关超时".to_string())?
        .map_err(|error| format!("连接远程网关失败: {error}"))?;
    if let Ok(mut value) = status.lock() {
        value.connected = true;
    }
    socket
        .send(Message::Text(
            json!({
                "type": "auth",
                "deviceId": config.device_id,
                "token": config.token,
                "offer": offer,
                "pcName": config.pc_name,
                "previousToken": config.previous_token,
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|error| format!("发送远程网关认证失败: {error}"))?;

    let mut links = HashMap::<String, RemoteLink>::new();
    let mut ticker = interval(Duration::from_secs(6));
    loop {
        tokio::select! {
            _ = stop_rx.changed() => return Ok(()),
            _ = ticker.tick() => {
                if !links.is_empty() {
                    if let Err(error) = sync_snapshot(&mut socket, &mut links, config, status, false, false).await {
                        crate::modules::logger::log_warn(&format!("[Codex Remote] 同步项目失败: {error}"));
                    }
                    if let Err(error) = poll_sessions(&mut socket, &mut links, config).await {
                        crate::modules::logger::log_warn(&format!("[Codex Remote] 同步会话失败: {error}"));
                    }
                }
            }
            message = socket.next() => {
                let Some(message) = message else {
                    return Err("远程网关连接已关闭".into());
                };
                let message = message.map_err(|error| format!("读取远程网关消息失败: {error}"))?;
                let Message::Text(message) = message else {
                    continue;
                };
                handle_frame(
                    &mut socket,
                    &mut links,
                    config,
                    status,
                    &message,
                ).await?;
            }
        }
    }
}

async fn handle_frame(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    config: &RemoteControlConfig,
    status: &Arc<Mutex<RuntimeStatus>>,
    raw: &str,
) -> Result<(), String> {
    let frame: Value =
        serde_json::from_str(raw).map_err(|_| "远程网关返回了无效消息".to_string())?;
    match frame.get("type").and_then(Value::as_str) {
        Some("authenticated") => {
            if let Ok(mut value) = status.lock() {
                value.authenticated = true;
                value.bound = frame.get("bound").and_then(Value::as_bool).unwrap_or(false);
            }
            if config.previous_token.is_some() {
                if let Ok(Some(mut current)) = read_config() {
                    current.previous_token = None;
                    let _ = write_config(&current);
                }
            }
            Ok(())
        }
        Some("bound") => {
            if let Ok(mut value) = status.lock() {
                value.bound = true;
            }
            Ok(())
        }
        Some("unbound") => {
            if let Ok(mut value) = status.lock() {
                value.bound = false;
            }
            links.clear();
            Ok(())
        }
        Some("leave") => {
            if let Some(peer) = frame.get("peer").and_then(Value::as_str) {
                links.remove(peer);
            }
            Ok(())
        }
        Some("join") => {
            let peer = frame
                .get("peer")
                .and_then(Value::as_str)
                .ok_or("远程连接缺少 peer")?
                .to_string();
            let nonce = frame
                .get("nonce")
                .and_then(Value::as_str)
                .ok_or("远程连接缺少 nonce")?;
            let public_key = frame
                .get("publicKey")
                .and_then(Value::as_str)
                .ok_or("远程连接缺少公钥")?;
            let (cipher, agent_public_key, salt) = build_cipher(config, &peer, nonce, public_key)?;
            links.insert(
                peer.clone(),
                RemoteLink {
                    cipher,
                    session_id: None,
                    last_snapshot_hash: None,
                },
            );
            socket
                .send(Message::Text(
                    json!({
                        "type": "ready",
                        "peer": peer,
                        "salt": salt,
                        "publicKey": agent_public_key,
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .map_err(|error| format!("发送远程握手响应失败: {error}"))?;
            if let Err(error) = sync_snapshot(socket, links, config, status, false, false).await {
                crate::modules::logger::log_warn(&format!(
                    "[Codex Remote] Codex 桌面实例暂不可用: {error}"
                ));
            }
            Ok(())
        }
        Some("box") => {
            let peer = frame
                .get("peer")
                .and_then(Value::as_str)
                .ok_or("远程加密消息缺少 peer")?
                .to_string();
            let message = {
                let link = links.get_mut(&peer).ok_or("远程加密消息的 peer 不存在")?;
                link.cipher.open(&frame)?
            };
            if message.get("type").and_then(Value::as_str) == Some("phone.refresh") {
                if let Err(error) = sync_snapshot(socket, links, config, status, true, true).await {
                    crate::modules::logger::log_warn(&format!(
                        "[Codex Remote] 刷新项目失败: {error}"
                    ));
                }
                return Ok(());
            }
            if message.get("type").and_then(Value::as_str) != Some("phone.command") {
                return Ok(());
            }
            handle_command(socket, links, config, status, &peer, message).await
        }
        _ => Ok(()),
    }
}

async fn handle_command(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    config: &RemoteControlConfig,
    status: &Arc<Mutex<RuntimeStatus>>,
    peer: &str,
    message: Value,
) -> Result<(), String> {
    let command_id = message
        .get("commandId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let command: PhoneCommand = match serde_json::from_value(message) {
        Ok(command) => command,
        Err(_) => {
            send_error(
                socket,
                links,
                peer,
                config,
                &command_id,
                None,
                "远程命令格式无效",
            )
            .await?;
            return Ok(());
        }
    };
    if let Err(error) = validate_command(&command, config) {
        send_error(
            socket,
            links,
            peer,
            config,
            &command.command_id,
            Some(command.action.as_str()),
            &error,
        )
        .await?;
        return Ok(());
    }
    if command.action == "getSession" || command.action == "openSession" {
        if let Some(link) = links.get_mut(peer) {
            link.session_id = command.session_id.clone();
        }
    }
    let mut session = None;
    let operation: Result<Value, String> = async {
        let result = match command.action.as_str() {
            "openProject" => {
                sync_snapshot(socket, links, config, status, true, true).await?;
                json!({ "opened": true })
            }
            "openSession" | "getSession" => {
                if command.action == "openSession" {
                    run_local_navigation(command.session_id.as_deref().unwrap_or("")).await?;
                }
                session = Some(
                    run_local_operation(
                        "session",
                        &json!({
                            "instanceId": DEFAULT_INSTANCE_ID,
                            "sessionId": command.session_id,
                            "cursor": command.cursor,
                        }),
                    )
                    .await?,
                );
                Value::Null
            }
            "sendMessage" => {
                let receipt = run_local_operation("send", &command_params(&command)).await?;
                if let Some(link) = links.get_mut(peer) {
                    link.session_id = receipt
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                receipt
            }
            "createSession" => {
                let receipt = run_local_operation("create", &command_params(&command)).await?;
                if let Some(link) = links.get_mut(peer) {
                    link.session_id = receipt
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                receipt
            }
            "stopRun" => run_local_operation("stop", &command_params(&command)).await?,
            "getControls" => run_local_operation("controls", &command_params(&command)).await?,
            "steerMessage" => run_local_operation("steer", &command_params(&command)).await?,
            "queueMessage" => run_local_operation("queue", &command_params(&command)).await?,
            "removeQueued" => run_local_operation("removeQueue", &command_params(&command)).await?,
            "replyPrompt" => run_local_operation("replyPrompt", &command_params(&command)).await?,
            "replyAsync" => run_local_operation("replyAsync", &command_params(&command)).await?,
            "renameThread" => run_local_operation("renameThread", &command_params(&command)).await?,
            "archiveThread" => run_local_operation("archiveThread", &command_params(&command)).await?,
            "searchSessions" => run_local_operation("searchSessions", &command_params(&command)).await?,
            "getPrediction" => run_local_operation("prediction", &command_params(&command)).await?,
            "accountBridge" => run_account_bridge(&command).await?,
            _ => return Err("远程操作暂未支持".into()),
        };
        Ok(result)
    }
    .await;
    let result = match operation {
        Ok(result) => result,
        Err(error) => {
            send_error(
                socket,
                links,
                peer,
                config,
                &command.command_id,
                Some(command.action.as_str()),
                &error,
            )
            .await?;
            return Ok(());
        }
    };
    send_message(
        socket,
        links,
        peer,
        json!({
            "version": PROTOCOL_VERSION,
            "type": "agent.ack",
            "commandId": command.command_id,
            "action": command.action,
            "result": result,
            "deviceId": config.device_id,
            "instanceId": DEFAULT_INSTANCE_ID,
        }),
    )
    .await?;
    if let Some(session) = session {
        send_session(socket, links, peer, config, command.command_id, session).await?;
    }
    if matches!(
        command.action.as_str(),
        "sendMessage" | "createSession" | "stopRun"
    ) {
        if let Err(error) = sync_snapshot(socket, links, config, status, true, false).await {
            crate::modules::logger::log_warn(&format!(
                "[Codex Remote] 同步会话状态失败: {error}"
            ));
        }
    }
    Ok(())
}

async fn run_account_bridge(command: &PhoneCommand) -> Result<Value, String> {
    let op = command.op.clone().unwrap_or_default();
    let params = command.params.clone().unwrap_or_else(|| json!({}));
    tokio::task::spawn_blocking(move || {
        crate::modules::codex_app_injection::remote_account_bridge(&op, &params)
    })
    .await
    .map_err(|error| format!("用量查询任务异常: {error}"))?
}

fn command_params(command: &PhoneCommand) -> Value {
    json!({
        "instanceId": DEFAULT_INSTANCE_ID,
        "projectId": command.project_id,
        "sessionId": command.session_id,
        "text": command.text,
        "commandId": command.command_id,
        "turnId": command.turn_id,
        "cursor": command.cursor,
        "queueId": command.queue_id,
        "promptId": command.prompt_id,
        "decision": command.decision,
        "answers": command.answers,
        "model": command.model,
        "effort": command.effort,
        "access": command.access,
        "images": command.images,
    })
}

fn validate_command(command: &PhoneCommand, config: &RemoteControlConfig) -> Result<(), String> {
    if command.version != PROTOCOL_VERSION || command.message_type != "phone.command" {
        return Err("远程命令协议版本不支持".into());
    }
    if command.command_id.is_empty()
        || command.command_id.len() > 160
        || !command
            .command_id
            .chars()
            .all(|value| value.is_ascii_alphanumeric() || matches!(value, '_' | ':' | '-'))
    {
        return Err("远程命令编号无效".into());
    }
    if command.device_id != config.device_id || command.instance_id != DEFAULT_INSTANCE_ID {
        return Err("目标 Codex 实例不匹配".into());
    }
    if !matches!(
        command.action.as_str(),
        "openProject"
            | "openSession"
            | "getSession"
            | "sendMessage"
            | "createSession"
            | "stopRun"
            | "steerMessage"
            | "queueMessage"
            | "removeQueued"
            | "getControls"
            | "replyPrompt"
            | "replyAsync"
            | "accountBridge"
            | "renameThread"
            | "archiveThread"
            | "searchSessions"
            | "getPrediction"
    ) {
        return Err("远程操作暂未支持".into());
    }
    if command.action == "accountBridge" {
        if !matches!(
            command.op.as_deref(),
            Some("ping" | "overview" | "logs" | "switch")
        ) {
            return Err("无效的用量操作".into());
        }
        if let Some(params) = &command.params {
            if !params.is_object()
                || serde_json::to_string(params)
                    .map(|s| s.len() > 16_384)
                    .unwrap_or(true)
            {
                return Err("用量参数无效".into());
            }
        }
    }
    if let Some(images) = command.images.as_ref() {
        if images.len() > 4 || images.iter().any(|value| {
            !value.starts_with("data:image/png;base64,")
                && !value.starts_with("data:image/jpeg;base64,")
                && !value.starts_with("data:image/gif;base64,")
                && !value.starts_with("data:image/webp;base64,")
                || value.len() > 2 * 1024 * 1024
        }) {
            return Err("图片格式或大小不符合要求（最多 4 张，单张不超过 1.5MB）".into());
        }
        if !matches!(
            command.action.as_str(),
            "sendMessage" | "createSession" | "steerMessage" | "queueMessage"
        ) {
            return Err("当前操作不支持图片附件".into());
        }
    }
    if matches!(
        command.action.as_str(),
        "sendMessage" | "createSession" | "steerMessage" | "queueMessage" | "replyAsync"
    ) && command.text.as_deref().unwrap_or("").trim().is_empty()
        && command.images.as_ref().is_none_or(|images| images.is_empty())
    {
        return Err("消息内容不能为空".into());
    }
    if command.action == "renameThread" {
        let name = command.text.as_deref().unwrap_or("").trim();
        if name.is_empty() || name.chars().count() > 160 {
            return Err("请输入 1 至 160 字的会话标题".into());
        }
    }
    if command.action == "searchSessions" {
        let keyword = command.text.as_deref().unwrap_or("").trim();
        if keyword.is_empty() || keyword.chars().count() > 120 {
            return Err("请输入 1 至 120 字的搜索内容".into());
        }
    }
    if command
        .text
        .as_ref()
        .is_some_and(|text| text.len() > 100_000)
    {
        return Err("消息内容过长".into());
    }
    if matches!(
        command.action.as_str(),
        "openSession"
            | "getSession"
            | "sendMessage"
            | "stopRun"
            | "steerMessage"
            | "queueMessage"
            | "removeQueued"
            | "replyPrompt"
            | "replyAsync"
            | "renameThread"
            | "archiveThread"
            | "getPrediction"
    ) && command.session_id.as_deref().unwrap_or("").is_empty()
    {
        return Err("会话编号不能为空".into());
    }
    if matches!(
        command.action.as_str(),
        "openSession"
            | "getSession"
            | "sendMessage"
            | "stopRun"
            | "steerMessage"
            | "queueMessage"
            | "removeQueued"
            | "replyPrompt"
            | "replyAsync"
            | "renameThread"
            | "archiveThread"
            | "getPrediction"
    ) && !is_local_session_id(command.session_id.as_deref().unwrap_or(""))
    {
        return Err("当前会话类型暂不支持远程操作".into());
    }
    if command.action == "getControls"
        && command.session_id.as_deref() != Some("new")
        && !is_local_session_id(command.session_id.as_deref().unwrap_or(""))
    {
        return Err("当前会话类型暂不支持远程操作".into());
    }
    if matches!(command.action.as_str(), "openProject" | "createSession") {
        let project_id = command.project_id.as_deref().unwrap_or("");
        if project_id.is_empty() || project_id.len() > 240 {
            return Err("项目编号无效".into());
        }
    }
    if matches!(
        command.action.as_str(),
        "stopRun" | "steerMessage" | "queueMessage" | "replyAsync"
    ) && command.turn_id.as_deref().unwrap_or("").is_empty()
    {
        return Err("轮次编号不能为空".into());
    }
    if command.action == "removeQueued" && command.queue_id.as_deref().unwrap_or("").is_empty() {
        return Err("排队消息编号不能为空".into());
    }
    if command.action == "replyPrompt" {
        if command.prompt_id.as_deref().unwrap_or("").is_empty()
            || command
                .prompt_id
                .as_deref()
                .is_some_and(|value| value.len() > 128)
            || !matches!(
                command.decision.as_deref(),
                Some("accept" | "decline" | "answer")
            )
        {
            return Err("无效的请求".into());
        }
        if command.decision.as_deref() == Some("answer")
            && command
                .answers
                .as_ref()
                .is_none_or(|answers| answers.is_empty())
        {
            return Err("请回答所有问题".into());
        }
        if command
            .answers
            .as_ref()
            .is_some_and(|answers| answers.iter().any(|value| value.len() > 12_000))
        {
            return Err("回答内容过长".into());
        }
    }
    if matches!(command.action.as_str(), "sendMessage" | "createSession") {
        if command
            .access
            .as_deref()
            .is_some_and(|value| !matches!(value, "ask" | "full"))
        {
            return Err("无效的权限模式".into());
        }
        if command
            .model
            .as_deref()
            .is_some_and(|value| value.is_empty() || value.len() > 200)
        {
            return Err("无效的模型".into());
        }
        if command
            .effort
            .as_deref()
            .is_some_and(|value| value.is_empty() || value.len() > 64)
        {
            return Err("无效的推理强度".into());
        }
        if command.effort.is_some() && command.model.is_none() {
            return Err("推理强度必须随模型一起提供".into());
        }
    }
    if command
        .session_id
        .as_deref()
        .is_some_and(|value| value.len() > 240)
        || command
            .turn_id
            .as_deref()
            .is_some_and(|value| value.len() > 160)
    {
        return Err("远程编号长度无效".into());
    }
    if let Some(cursor) = command.cursor.as_deref() {
        if command.action != "getSession" || cursor.is_empty() || cursor.len() > 4096 {
            return Err("消息游标无效".into());
        }
    }
    Ok(())
}

fn is_local_session_id(value: &str) -> bool {
    value
        .strip_prefix("local:")
        .and_then(|value| uuid::Uuid::parse_str(value).ok())
        .is_some()
}

async fn sync_snapshot(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    config: &RemoteControlConfig,
    _status: &Arc<Mutex<RuntimeStatus>>,
    force_eval: bool,
    force_send: bool,
) -> Result<(), String> {
    let snapshot = run_local_operation(
        "snapshot",
        &json!({ "instanceId": DEFAULT_INSTANCE_ID, "force": force_eval }),
    )
    .await?;
    let projects = snapshot.get("projects").cloned().unwrap_or_else(|| json!([]));
    let recent = snapshot.get("recent").cloned().unwrap_or_else(|| json!([]));
    let recent_unavailable = snapshot
        .get("recentUnavailable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let signature_bytes = serde_json::to_vec(&json!({
        "projects": &projects,
        "recent": &recent,
        "recentUnavailable": recent_unavailable,
    }))
    .unwrap_or_default();
    let signature: String = Sha256::digest(&signature_bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let packet = json!({
        "version": PROTOCOL_VERSION,
        "type": "agent.snapshot",
        "deviceId": config.device_id,
        "instanceId": DEFAULT_INSTANCE_ID,
        "pcName": config.pc_name,
        "platform": std::env::consts::OS,
        "clientVersion": env!("CARGO_PKG_VERSION"),
        "agentVersion": AGENT_VERSION,
        "supportsImages": false,
        "capabilities": {
            "accountBridge": true
        },
        "updatedAt": chrono::Utc::now().timestamp_millis(),
        "projects": projects,
        "recent": recent,
        "recentUnavailable": recent_unavailable,
    });
    for link in links.values_mut() {
        if force_send || link.last_snapshot_hash.as_deref() != Some(signature.as_str()) {
            send_box(socket, link, packet.clone()).await?;
            link.last_snapshot_hash = Some(signature.clone());
        }
    }
    Ok(())
}

async fn poll_sessions(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    config: &RemoteControlConfig,
) -> Result<(), String> {
    let peers = links
        .iter()
        .filter_map(|(peer, link)| {
            link.session_id
                .clone()
                .map(|session| (peer.clone(), session))
        })
        .collect::<Vec<_>>();
    for (peer, session_id) in peers {
        let Ok(session) = run_local_operation(
            "session",
            &json!({
                "instanceId": DEFAULT_INSTANCE_ID,
                "sessionId": session_id,
                "cursor": null,
            }),
        )
        .await
        else {
            continue;
        };
        send_session(socket, links, &peer, config, String::new(), session).await?;
    }
    Ok(())
}

async fn send_session(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    peer: &str,
    config: &RemoteControlConfig,
    command_id: String,
    session: Value,
) -> Result<(), String> {
    let session_id = session
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    send_message(
        socket,
        links,
        peer,
        json!({
            "version": PROTOCOL_VERSION,
            "type": "agent.session",
            "commandId": command_id,
            "session": {
                "deviceId": config.device_id,
                "instanceId": DEFAULT_INSTANCE_ID,
                "sessionId": session_id,
                "projectId": session.get("projectId").cloned().unwrap_or_else(|| json!("")),
                "title": session.get("title").cloned().unwrap_or_else(|| json!("")),
                "updatedAt": session.get("updatedAt").cloned().unwrap_or_else(|| json!(0)),
                "historyComplete": session.get("historyComplete").cloned().unwrap_or_else(|| json!(false)),
                "nextCursor": session.get("nextCursor").cloned().unwrap_or_else(|| Value::Null),
                "beforeId": session.get("beforeId").cloned().unwrap_or_else(|| Value::Null),
                "startedAt": session.get("startedAt").cloned().unwrap_or_else(|| Value::Null),
                "endedAt": session.get("endedAt").cloned().unwrap_or_else(|| Value::Null),
                "messages": session.get("messages").cloned().unwrap_or_else(|| json!([])),
            },
        }),
    )
    .await
}

async fn send_error(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    peer: &str,
    config: &RemoteControlConfig,
    command_id: &str,
    action: Option<&str>,
    message: &str,
) -> Result<(), String> {
    send_message(
        socket,
        links,
        peer,
        json!({
            "version": PROTOCOL_VERSION,
            "type": "agent.error",
            "commandId": command_id,
            "action": action,
            "message": message,
            "deviceId": config.device_id,
            "instanceId": DEFAULT_INSTANCE_ID,
        }),
    )
    .await
}

async fn send_message(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    links: &mut HashMap<String, RemoteLink>,
    peer: &str,
    message: Value,
) -> Result<(), String> {
    let link = links.get_mut(peer).ok_or("远程连接已断开")?;
    send_box(socket, link, message).await
}

async fn send_box(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    link: &mut RemoteLink,
    message: Value,
) -> Result<(), String> {
    let frame = link.cipher.seal(&message)?;
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .map_err(|error| format!("发送远程消息失败: {error}"))
}

async fn run_local_operation(operation: &str, params: &Value) -> Result<Value, String> {
    let expression = format!(
        "({REMOTE_SCRIPT})({},{},{SESSION_RPC},{INTERACTIONS_SCRIPT})",
        serde_json::to_string(operation).map_err(|error| error.to_string())?,
        serde_json::to_string(params).map_err(|error| error.to_string())?,
    );
    timeout(
        CONTROL_TIMEOUT,
        super::codex_app_injection::evaluate_remote_control_expression(
            DEFAULT_INSTANCE_ID,
            &expression,
        ),
    )
    .await
    .map_err(|_| "连接本地 Codex 超时".to_string())?
}

async fn run_local_navigation(session_id: &str) -> Result<(), String> {
    let thread_id = session_id
        .strip_prefix("local:")
        .and_then(|value| uuid::Uuid::parse_str(value).ok())
        .ok_or("当前会话类型暂不支持远程导航")?
        .hyphenated()
        .to_string();
    let expression = format!(
        "({NAVIGATION_SCRIPT})(\"open\",{},{} )",
        serde_json::to_string(&thread_id).map_err(|error| error.to_string())?,
        SESSION_RPC,
    );
    let result = timeout(
        CONTROL_TIMEOUT,
        super::codex_app_injection::evaluate_remote_control_expression(
            DEFAULT_INSTANCE_ID,
            &expression,
        ),
    )
    .await
    .map_err(|_| "打开本地 Codex 会话超时".to_string())??;
    match result.as_str() {
        Some("opened" | "dispatched") => Ok(()),
        _ => Err("当前 Codex 窗口无法打开目标会话".into()),
    }
}

fn build_cipher(
    config: &RemoteControlConfig,
    peer: &str,
    nonce: &str,
    peer_public_key: &str,
) -> Result<(Cipher, String, String), String> {
    let peer_bytes = URL_SAFE_NO_PAD
        .decode(peer_public_key)
        .map_err(|_| "远程连接公钥无效")?;
    if peer_bytes.len() != 65 {
        return Err("远程连接公钥长度无效".into());
    }
    let salt = random_base64(32);
    let rng = SystemRandom::new();
    let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| "生成远程连接密钥失败")?;
    let public = private
        .compute_public_key()
        .map_err(|_| "生成远程连接公钥失败")?;
    let shared = agreement::agree_ephemeral(
        private,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, peer_bytes),
        |key| key.to_vec(),
    )
    .map_err(|_| "远程连接密钥协商失败")?;
    let agent_key = derive_channel_key(&shared, &salt, config, peer, nonce, "agent")?;
    let phone_key = derive_channel_key(&shared, &salt, config, peer, nonce, "phone")?;
    Ok((
        Cipher {
            outbound: Aes256Gcm::new_from_slice(&agent_key).map_err(|_| "远程加密密钥无效")?,
            inbound: Aes256Gcm::new_from_slice(&phone_key).map_err(|_| "远程加密密钥无效")?,
            peer: peer.to_string(),
            sent: 0,
            received: 0,
        },
        URL_SAFE_NO_PAD.encode(public.as_ref()),
        salt,
    ))
}

fn derive_channel_key(
    shared: &[u8],
    salt: &str,
    config: &RemoteControlConfig,
    peer: &str,
    nonce: &str,
    direction: &str,
) -> Result<[u8; 32], String> {
    let salt = URL_SAFE_NO_PAD
        .decode(salt)
        .map_err(|_| "远程连接 salt 无效")?;
    let info = serde_json::to_vec(&json!([
        "codex-remote/2",
        config.device_id,
        peer,
        nonce,
        direction
    ]))
    .map_err(|_| "远程连接上下文无效")?;
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(shared);
    let info_refs = [info.as_slice()];
    let okm = prk
        .expand(&info_refs, HkdfLength)
        .map_err(|_| "远程连接密钥派生失败")?;
    let mut result = [0u8; 32];
    okm.fill(&mut result).map_err(|_| "远程连接密钥派生失败")?;
    Ok(result)
}

impl Cipher {
    fn seal(&mut self, message: &Value) -> Result<Value, String> {
        self.sent = self.sent.checked_add(1).ok_or("远程发送序号溢出")?;
        let nonce = sequence_nonce(self.sent);
        let plaintext = serde_json::to_vec(message).map_err(|error| error.to_string())?;
        let body = self
            .outbound
            .encrypt(Nonce::<U12>::from_slice(&nonce), plaintext.as_ref())
            .map_err(|_| "远程消息加密失败")?;
        Ok(json!({
            "type": "box",
            "peer": self.peer,
            "seq": self.sent,
            "body": URL_SAFE_NO_PAD.encode(body),
        }))
    }

    fn open(&mut self, frame: &Value) -> Result<Value, String> {
        if frame.get("type").and_then(Value::as_str) != Some("box")
            || frame.get("peer").and_then(Value::as_str) != Some(self.peer.as_str())
        {
            return Err("远程消息 peer 不匹配".into());
        }
        let sequence = frame
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or("远程消息序号无效")?;
        let expected = self.received.checked_add(1).ok_or("远程消息序号溢出")?;
        if sequence != expected {
            return Err("远程消息序号异常".into());
        }
        let body = URL_SAFE_NO_PAD
            .decode(
                frame
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
            .map_err(|_| "远程消息密文无效")?;
        let nonce = sequence_nonce(sequence);
        let plaintext = self
            .inbound
            .decrypt(Nonce::<U12>::from_slice(&nonce), body.as_ref())
            .map_err(|_| "远程消息解密失败")?;
        self.received = sequence;
        serde_json::from_slice(&plaintext).map_err(|_| "远程消息正文无效".into())
    }
}

fn sequence_nonce(sequence: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

#[cfg(test)]
mod tests {
    use super::{code_offer, generate_fixed_code, is_local_session_id, sequence_nonce};

    #[test]
    fn generated_pairing_code_has_expected_shape_and_offer() {
        let code = generate_fixed_code();
        assert_eq!(code.len(), 19);
        assert_eq!(code.matches('-').count(), 3);
        assert!(code_offer(&code).is_ok());
        assert_eq!(
            code_offer("2345-6789-ABCD-EFGH").unwrap(),
            "80dcb5543fa582ffed6660de174f47585124929fa84270d9da250658b6920c8a"
        );
    }

    #[test]
    fn sequence_nonce_keeps_the_counter_in_the_last_eight_bytes() {
        let nonce = sequence_nonce(0x0102_0304_0506_0708);
        assert_eq!(&nonce[..4], &[0, 0, 0, 0]);
        assert_eq!(&nonce[4..], &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn local_session_ids_require_a_uuid() {
        assert!(is_local_session_id(
            "local:12345678-1234-1234-1234-123456789abc"
        ));
        assert!(!is_local_session_id("local:client-new-thread:1"));
        assert!(!is_local_session_id(
            "remote:12345678-1234-1234-1234-123456789abc"
        ));
    }
}
