//! SSH 连接建立：认证、按会话类型打开 shell / SFTP 通道并登记会话。

use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::client;
use russh::keys::{
    load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh_sftp::client::SftpSession;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::operation_log::{OperationLogDraft, OperationLogger};
use crate::ssh::detect_encrypted_by_header;
use crate::ssh::shell::pump;
use crate::ssh::{ConnState, HostKeyState, SessionInfo, SshHandle, SshManager};
use crate::storage::{resolve_connection_auth, Connection, Db};

fn session_type_label(session_type: &str) -> &'static str {
    match session_type {
        "ssh" => "SSH",
        "sftp" => "SFTP",
        _ => "SSH & SFTP",
    }
}

/// 主机密钥确认事件负载（首次连接 / 指纹变更）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostKeyVerifyPayload {
    conn_id: String,
    host: String,
    port: u16,
    key_type: String,
    fingerprint: String,
    public_key: String,
    /// 是否与已保存记录不一致（变更警告）
    changed: bool,
    old_fingerprint: Option<String>,
}

/// 提取服务器公钥的类型、指纹与 OpenSSH 文本（证书取内层公钥）。
fn public_key_info(key: &PublicKeyOrCertificate) -> (String, String, String) {
    let pk: PublicKey = match key {
        PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
        PublicKeyOrCertificate::Certificate(cert) => PublicKey::new(cert.public_key().clone(), ""),
    };
    (
        pk.algorithm().as_str().to_string(),
        pk.fingerprint(HashAlg::Sha256).to_string(),
        pk.to_openssh().unwrap_or_default(),
    )
}

/// russh 客户端回调：TOFU 主机密钥校验（首次确认保存，变更时警告确认）。
pub(crate) struct SshHandler {
    app: AppHandle,
    conn_id: String,
    host: String,
    port: u16,
}

impl SshHandler {
    fn new(app: AppHandle, conn_id: String, host: String, port: u16) -> Self {
        Self {
            app,
            conn_id,
            host,
            port,
        }
    }

    /// 记录拒绝原因，供连接错误信息映射。
    fn set_rejection(&self, reason: &str) {
        if let Ok(mut map) = self.app.state::<HostKeyState>().rejections.lock() {
            map.insert(self.conn_id.clone(), reason.to_string());
        }
    }
}

impl client::Handler for SshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (key_type, fingerprint, public_key) = public_key_info(server_public_key);

        // 查询已保存的主机公钥：完全匹配则直接信任
        let known = match self.app.state::<Db>().0.lock() {
            Ok(storage) => storage
                .get_known_host(&self.host, self.port, &key_type)
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let (changed, old_fingerprint) = match &known {
            Some((stored_key, _)) if stored_key == &public_key => return Ok(true),
            Some((_, stored_fp)) => (true, Some(stored_fp.clone())),
            None => (false, None),
        };

        // 未知或已变更：发事件等待前端用户确认（ssh_confirm_host_key）
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        match self.app.state::<HostKeyState>().pending.lock() {
            Ok(mut map) => {
                map.insert(self.conn_id.clone(), tx);
            }
            Err(_) => return Ok(false),
        }
        let _ = self.app.emit(
            "ssh-host-key-verify",
            HostKeyVerifyPayload {
                conn_id: self.conn_id.clone(),
                host: self.host.clone(),
                port: self.port,
                key_type: key_type.clone(),
                fingerprint: fingerprint.clone(),
                public_key: public_key.clone(),
                changed,
                old_fingerprint: old_fingerprint.clone(),
            },
        );

        // 等待用户决策（超时视为取消；外层连接超时应大于此值）
        let decision = tokio::time::timeout(Duration::from_secs(110), rx).await;
        if let Ok(mut map) = self.app.state::<HostKeyState>().pending.lock() {
            map.remove(&self.conn_id);
        }

        let target = format!("{}:{} ({key_type})", self.host, self.port);
        match decision {
            Ok(Ok(true)) => {
                // 用户接受：保存/更新主机公钥（best-effort）
                if let Ok(storage) = self.app.state::<Db>().0.lock() {
                    let _ = storage.upsert_known_host(
                        &self.host,
                        self.port,
                        &key_type,
                        &public_key,
                        &fingerprint,
                    );
                }
                if let Some(logger) = self.app.try_state::<OperationLogger>() {
                    let detail = if changed {
                        format!("已信任变更后的主机密钥，新指纹：{fingerprint}")
                    } else {
                        format!("首次信任主机密钥，指纹：{fingerprint}")
                    };
                    let draft = if changed {
                        OperationLogDraft::warn("security", "trust_host_key")
                    } else {
                        OperationLogDraft::info("security", "trust_host_key")
                    };
                    logger.log(draft.with_target(&target).with_detail(detail));
                }
                Ok(true)
            }
            Ok(Ok(false)) => {
                let reason = "已取消主机密钥确认，连接已终止";
                self.set_rejection(reason);
                if let Some(logger) = self.app.try_state::<OperationLogger>() {
                    logger.log(
                        OperationLogDraft::warn("security", "reject_host_key")
                            .with_target(&target)
                            .with_result("cancelled")
                            .with_detail(if changed {
                                "拒绝变更后的主机密钥"
                            } else {
                                "拒绝新的主机密钥"
                            })
                            .with_error(reason),
                    );
                }
                Ok(false)
            }
            _ => {
                let reason = "主机密钥确认超时，连接已终止";
                self.set_rejection(reason);
                if let Some(logger) = self.app.try_state::<OperationLogger>() {
                    logger.log(
                        OperationLogDraft::warn("security", "reject_host_key")
                            .with_target(&target)
                            .with_result("cancelled")
                            .with_detail(if changed {
                                "主机密钥确认超时"
                            } else {
                                "新主机密钥确认超时"
                            })
                            .with_error(reason),
                    );
                }
                Ok(false)
            }
        }
    }
}

/// 私钥加载错误映射为可读提示（纯函数，便于单测）。
fn describe_key_error(
    path: &str,
    passphrase_provided: bool,
    encrypted: bool,
    e: &russh::keys::Error,
) -> String {
    use russh::keys::Error;
    if matches!(e, Error::KeyIsEncrypted) {
        return "私钥已加密，请在连接配置中填写私钥口令".to_string();
    }
    if encrypted {
        return if passphrase_provided {
            "私钥口令错误，请检查后重试".to_string()
        } else {
            "私钥已加密，请在连接配置中填写私钥口令".to_string()
        };
    }
    match e {
        Error::UnsupportedKeyType { .. } => {
            "不支持的私钥格式（支持 OpenSSH / PEM / PPK）".to_string()
        }
        Error::IO(_) => format!("私钥文件无法读取（权限不足或文件被占用）：{path}"),
        _ => format!("私钥读取失败：{path}（格式无法识别或文件已损坏）"),
    }
}

/// 测试连接复用库存凭据前，确认目标与认证方式未发生变化。
fn validate_reusable_target(
    conn: &Connection,
    host: &str,
    port: u16,
    username: &str,
    auth_type: &str,
    private_key_path: &str,
) -> Result<(), String> {
    let stored_port = u16::try_from(conn.port)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("连接端口无效：{}", conn.port))?;
    if conn.host != host
        || stored_port != port
        || conn.username != username
        || conn.auth_type != auth_type
    {
        return Err("已修改主机、用户名或认证方式，请重新输入密码/口令后再测试".to_string());
    }
    if auth_type == "key" && conn.private_key_path != private_key_path {
        return Err("已修改私钥文件，请重新输入私钥口令后再测试".to_string());
    }
    Ok(())
}

/// 加载私钥文件并生成友好错误信息。
fn load_private_key(path: &str, passphrase: &str) -> Result<russh::keys::PrivateKey, String> {
    let provided = !passphrase.is_empty();
    match load_secret_key(path, provided.then_some(passphrase)) {
        Ok(key) => Ok(key),
        Err(e) => {
            // 判定是否为加密密钥：库直接告知 / 文件头特征 /
            // 带口令失败但无口令时报 KeyIsEncrypted（覆盖 OpenSSH 格式口令错误）
            let encrypted = matches!(e, russh::keys::Error::KeyIsEncrypted)
                || std::fs::read_to_string(path)
                    .ok()
                    .map(Zeroizing::new)
                    .and_then(|c| detect_encrypted_by_header(c.as_str()))
                    .unwrap_or(false)
                || (provided
                    && matches!(
                        load_secret_key(path, None),
                        Err(russh::keys::Error::KeyIsEncrypted)
                    ));
            Err(describe_key_error(path, provided, encrypted, &e))
        }
    }
}

/// 展开路径开头的 `~` / `~/` 为用户主目录。
fn expand_tilde(app: &AppHandle, path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = app.path().home_dir() {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

/// SSH 客户端标识。
///
/// 部分服务器（网络设备/堡垒机）只放行特定客户端软件：russh 默认的
/// `SSH-2.0-russh_x.y` 会被拒绝，并在 banner 后附加明文提示，导致客户端
/// 将文本误读为包长度而握手失败。使用 OpenSSH 兼容标识以获得广泛兼容性。
const CLIENT_ID: &str = "SSH-2.0-OpenSSH_9.6";

/// 若包长度字段的 4 个字节均为可打印 ASCII，返回对应文本（用于错误提示）。
fn printable_packet_length_prefix(len: usize) -> Option<String> {
    if len > u32::MAX as usize {
        return None;
    }
    let bytes = (len as u32).to_be_bytes();
    if bytes.iter().all(|b| (0x20..=0x7e).contains(b)) {
        Some(bytes.iter().map(|&b| b as char).collect())
    } else {
        None
    }
}

/// 算法类别中文名（用于握手错误提示）。
fn algorithm_kind_label(kind: &russh::AlgorithmKind) -> &'static str {
    match kind {
        russh::AlgorithmKind::Kex => "密钥交换",
        russh::AlgorithmKind::Key => "主机密钥",
        russh::AlgorithmKind::Cipher => "加密",
        russh::AlgorithmKind::Mac => "MAC",
        russh::AlgorithmKind::Compression => "压缩",
    }
}

/// 握手错误映射为可读提示（纯函数，便于单测）。
fn describe_handshake_error(e: &russh::Error) -> String {
    use russh::Error;
    match e {
        Error::PacketSize(len) => {
            let mut msg = format!("服务器返回的数据不符合 SSH 协议（包长度 {len}");
            if let Some(prefix) = printable_packet_length_prefix(*len) {
                msg.push_str(&format!("，收到的数据以“{prefix}…”开头"));
            }
            msg.push_str("）。请确认目标端口为 SSH 服务；部分设备还会拒绝不认识的客户端软件标识");
            msg
        }
        Error::Version => "服务器返回了无效的 SSH 版本信息，请确认目标端口为 SSH 服务".to_string(),
        Error::NoCommonAlgo { kind, .. } => format!(
            "服务器与客户端没有共同支持的{}算法（设备可能过旧）",
            algorithm_kind_label(kind)
        ),
        Error::Disconnect => {
            "服务器拒绝了连接或主动断开（可能限制了客户端软件或来源 IP）".to_string()
        }
        Error::HUP => "服务器关闭了连接".to_string(),
        _ => e.to_string(),
    }
}

/// 建立 SSH 连接并完成认证（不打开任何通道），供连接与测试连接复用。
#[allow(clippy::too_many_arguments)]
async fn establish(
    app: &AppHandle,
    conn_id: &str,
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    auth_type: &str,
    private_key_path: &str,
    key_passphrase: &str,
) -> Result<client::Handle<SshHandler>, String> {
    let addr = format!("{host}:{port}");

    // 快速可达性探测（DNS + TCP），保证不可达主机仍快速失败
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::TcpStream::connect(addr.as_str()),
    )
    .await
    .map_err(|_| "连接超时".to_string())?
    .map_err(|e| format!("连接失败: {e}"))?;

    // 连接配置：30s 保活（防 NAT/防火墙静默断链）、低延迟
    let config = Arc::new(client::Config {
        client_id: russh::SshId::Standard(CLIENT_ID.into()),
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    });

    let handler = SshHandler::new(app.clone(), conn_id.to_string(), host.to_string(), port);

    // 握手包含可能的主机密钥确认交互，使用宽松超时
    let mut session = tokio::time::timeout(
        Duration::from_secs(120),
        client::connect(config, addr.as_str(), handler),
    )
    .await
    .map_err(|_| "连接超时".to_string())?
    .map_err(|e| {
        // 主机密钥确认被取消/超时：返回具体原因而非底层错误
        if let Ok(mut map) = app.state::<HostKeyState>().rejections.lock() {
            if let Some(reason) = map.remove(conn_id) {
                return reason;
            }
        }
        format!("连接失败: {}", describe_handshake_error(&e))
    })?;

    // 清理可能残留的拒绝原因
    if let Ok(mut map) = app.state::<HostKeyState>().rejections.lock() {
        map.remove(conn_id);
    }

    if auth_type == "key" {
        // 私钥认证：读取私钥文件（口令由调用方解密后传入）
        let path = expand_tilde(app, private_key_path.trim());
        if path.is_empty() {
            return Err("未配置私钥文件".to_string());
        }
        if !std::path::Path::new(&path).is_file() {
            return Err(format!("私钥文件不存在：{path}"));
        }
        let key = load_private_key(&path, key_passphrase)?;
        let hash_alg = session
            .best_supported_rsa_hash()
            .await
            .map_err(|e| format!("认证协商失败: {e}"))?
            .flatten();
        let auth = tokio::time::timeout(
            Duration::from_secs(10),
            session.authenticate_publickey(
                username.to_string(),
                PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
            ),
        )
        .await
        .map_err(|_| "认证超时".to_string())?
        .map_err(|e| format!("认证失败: {e}"))?;
        if !auth.success() {
            return Err("私钥未被服务器接受（请确认公钥已加入服务器 authorized_keys）".to_string());
        }
    } else {
        // 密码认证（调用方传入明文密码）
        let auth = tokio::time::timeout(
            Duration::from_secs(10),
            session.authenticate_password(username.to_string(), password),
        )
        .await
        .map_err(|_| "认证超时".to_string())?
        .map_err(|e| format!("认证失败: {e}"))?;
        if !auth.success() {
            return Err("用户名或密码错误".to_string());
        }
    }

    Ok(session)
}

/// 建立 SSH 会话并记录操作日志。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn ssh_connect(
    app: AppHandle,
    state: State<'_, SshManager>,
    db: State<'_, Db>,
    logger: State<'_, OperationLogger>,
    conn_id: String,
    connection_id: String,
    cols: Option<u32>,
    rows: Option<u32>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut info = None;
    let result = open_ssh_session(
        &app,
        state.inner(),
        db.inner(),
        &conn_id,
        &connection_id,
        cols,
        rows,
        &mut info,
    )
    .await;
    let target = info
        .as_ref()
        .map(SessionInfo::label)
        .unwrap_or_else(|| connection_id.clone());
    match &result {
        Ok(()) => {
            let detail = info
                .as_ref()
                .map(|info| format!("{} 会话已建立", session_type_label(&info.session_type)))
                .unwrap_or_else(|| "SSH 会话已建立".to_string());
            logger.log(
                OperationLogDraft::info("connection", "connect")
                    .with_target(target)
                    .with_detail(detail)
                    .with_duration(started.elapsed()),
            );
        }
        Err(error) => {
            logger.log(
                OperationLogDraft::error("connection", "connect")
                    .with_target(target)
                    .with_detail("建立 SSH 会话")
                    .with_error(error)
                    .with_duration(started.elapsed()),
            );
        }
    }
    result
}

/// 建立 SSH 会话。
///
/// 按 `session_type` 打开对应通道：
/// - `sftp`：仅打开 SFTP 子系统
/// - `ssh`：仅打开 shell 终端
/// - 其他（`ssh_sftp`）：两者都打开
///
/// 认证信息（主机、用户名、认证方式与凭据）全部由后端按连接 id 读取，
/// 前端不再传递任何凭据。认证成功后记录"最近连接"（best-effort）。
#[allow(clippy::too_many_arguments)]
async fn open_ssh_session(
    app: &AppHandle,
    manager: &SshManager,
    db: &Db,
    conn_id: &str,
    connection_id: &str,
    cols: Option<u32>,
    rows: Option<u32>,
    info_out: &mut Option<SessionInfo>,
) -> Result<(), String> {
    // 若该 tab 已存在会话（重连），先中止旧的数据泵任务
    {
        let mut map = manager.0.lock().map_err(|e| e.to_string())?;
        if let Some(old) = map.remove(conn_id) {
            if let Some(shell) = old.shell {
                shell.task.abort();
            }
        }
    }

    let (source, store) = {
        let storage = db.0.lock().map_err(|e| e.to_string())?;
        (
            storage
                .connection_auth_source(connection_id)
                .map_err(|e| e.to_string())?,
            storage.credential_store_handle(),
        )
    };
    let source = source.ok_or_else(|| "连接不存在或已被删除".to_string())?;
    let auth = tauri::async_runtime::spawn_blocking(move || {
        resolve_connection_auth(source, store.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let conn = &auth.connection;
    let port = u16::try_from(conn.port)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("连接端口无效：{}", conn.port))?;
    let session_type = conn.type_.clone();
    let info = SessionInfo {
        name: conn.name.clone(),
        host: conn.host.clone(),
        port,
        username: conn.username.clone(),
        session_type: session_type.clone(),
    };
    *info_out = Some(info.clone());

    let session = establish(
        app,
        conn_id,
        &conn.host,
        port,
        &conn.username,
        &auth.password,
        &conn.auth_type,
        &conn.private_key_path,
        &auth.key_passphrase,
    )
    .await?;
    // 句柄需随会话常驻：系统监控会在同一连接上打开独立的 exec 通道
    let session = Arc::new(tokio::sync::Mutex::new(session));

    // 认证成功，记录最近连接（失败仅忽略，不影响本次连接）
    if let Ok(mut storage) = db.0.lock() {
        let _ = storage.record_recent(
            connection_id,
            &conn.name,
            &session_type,
            &conn.host,
            port as i64,
            &conn.username,
            &conn.remark,
        );
    }

    let open_shell = session_type != "sftp";
    let open_sftp = session_type != "ssh";

    let mut state_out = ConnState {
        shell: None,
        sftp: None,
        session: session.clone(),
        info,
    };

    // 打开 shell 终端通道并启动输出泵
    if open_shell {
        let channel = session
            .lock()
            .await
            .channel_open_session()
            .await
            .map_err(|e| e.to_string())?;
        let (read, write) = channel.split();

        // 前端传入实际终端尺寸，未提供时退回 80x24
        let cols = cols.unwrap_or(80).clamp(2, 500);
        let rows = rows.unwrap_or(24).clamp(1, 500);
        write
            .request_pty(false, "xterm-256color", cols, rows, 0, 0, &[])
            .await
            .map_err(|e| format!("请求 PTY 失败: {e}"))?;
        write
            .request_shell(true)
            .await
            .map_err(|e| format!("启动 shell 失败: {e}"))?;

        let write = Arc::new(tokio::sync::Mutex::new(write));
        let task = tauri::async_runtime::spawn(pump(
            app.clone(),
            SshManager(manager.0.clone()),
            conn_id.to_string(),
            read,
            write.clone(),
        ));
        state_out.shell = Some(SshHandle { write, task });
    }

    // 打开 SFTP 子系统通道
    if open_sftp {
        let channel = session
            .lock()
            .await
            .channel_open_session()
            .await
            .map_err(|e| format!("SFTP 通道打开失败: {e}"))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| format!("SFTP 子系统启动失败: {e}"))?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| format!("SFTP 初始化失败: {e}"))?;
        state_out.sftp = Some(Arc::new(sftp));
    }

    // 登记会话
    let mut map = manager.0.lock().map_err(|e| e.to_string())?;
    map.insert(conn_id.to_string(), state_out);
    Ok(())
}

/// 测试连接并记录操作日志。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn ssh_test_connection(
    app: AppHandle,
    db: State<'_, Db>,
    logger: State<'_, OperationLogger>,
    host: String,
    port: u16,
    username: String,
    password: String,
    auth_type: String,
    private_key_path: String,
    key_passphrase: String,
    connection_id: Option<String>,
) -> Result<(), String> {
    let started = Instant::now();
    let target = format!("{username}@{host}:{port}");
    let password = Zeroizing::new(password);
    let key_passphrase = Zeroizing::new(key_passphrase);
    let result = test_connection_inner(
        &app,
        db.inner(),
        &host,
        port,
        &username,
        password.as_str(),
        &auth_type,
        &private_key_path,
        key_passphrase.as_str(),
        connection_id.as_deref(),
    )
    .await;
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "test_connection")
                .with_target(target)
                .with_detail("测试连接通过")
                .with_duration(started.elapsed()),
        ),
        Err(error) => logger.log(
            OperationLogDraft::error("connection", "test_connection")
                .with_target(target)
                .with_detail("测试 SSH 连接")
                .with_error(error)
                .with_duration(started.elapsed()),
        ),
    }
    result
}

/// 测试连接：完成 TCP/握手/认证后立即断开（不打开通道、不记录最近连接）。
///
/// 编辑模式下密码/私钥口令留空时会使用数据库中已保存的值（掩码语义）；
/// 但仅当目标主机、端口、用户名、认证方式（及私钥路径）与库存记录一致时，
/// 避免把已保存凭据用于任意主机。
#[allow(clippy::too_many_arguments)]
async fn test_connection_inner(
    app: &AppHandle,
    db: &Db,
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    auth_type: &str,
    private_key_path: &str,
    key_passphrase: &str,
    connection_id: Option<&str>,
) -> Result<(), String> {
    // 编辑模式：补全未修改的密码/口令（先取库存值并释放锁，再进入网络等待）
    let mut password = Zeroizing::new(password.to_string());
    let mut key_passphrase = Zeroizing::new(key_passphrase.to_string());
    if let Some(id) = connection_id {
        let need_password = auth_type != "key" && password.is_empty();
        let need_passphrase = auth_type == "key" && key_passphrase.is_empty();
        if need_password || need_passphrase {
            let (source, store) = {
                let storage = db.0.lock().map_err(|e| e.to_string())?;
                (
                    storage
                        .connection_auth_source(id)
                        .map_err(|e| e.to_string())?,
                    storage.credential_store_handle(),
                )
            };
            let source = source.ok_or_else(|| "连接不存在或已被删除".to_string())?;
            validate_reusable_target(
                &source.connection,
                host,
                port,
                username,
                auth_type,
                private_key_path,
            )?;

            let mut auth = tauri::async_runtime::spawn_blocking(move || {
                resolve_connection_auth(source, store.as_ref())
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
            if need_password {
                *password = std::mem::take(&mut auth.password);
            }
            if need_passphrase {
                *key_passphrase = std::mem::take(&mut auth.key_passphrase);
            }
        }
    }

    // 测试连接同样需要主机密钥确认；用临时 id 关联前端弹窗
    let confirm_id = format!("test-{}", Uuid::new_v4());
    let session = establish(
        app,
        &confirm_id,
        host,
        port,
        username,
        password.as_str(),
        auth_type,
        private_key_path,
        key_passphrase.as_str(),
    )
    .await?;

    // 优雅断开测试会话
    let _ = session
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await;
    Ok(())
}

/// 前端对主机密钥确认弹窗的响应（接受 / 取消）。
#[tauri::command]
pub fn ssh_confirm_host_key(
    state: State<'_, HostKeyState>,
    conn_id: String,
    accept: bool,
) -> Result<(), String> {
    let sender = state
        .pending
        .lock()
        .map_err(|e| e.to_string())?
        .remove(&conn_id);
    if let Some(tx) = sender {
        let _ = tx.send(accept);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::Error;

    fn test_connection(port: i64, auth_type: &str, key_path: &str) -> Connection {
        Connection {
            id: "c1".into(),
            name: "测试".into(),
            type_: "ssh".into(),
            host: "10.0.0.1".into(),
            port,
            username: "root".into(),
            remark: String::new(),
            group_id: "g1".into(),
            auth_type: auth_type.into(),
            private_key_path: key_path.into(),
            has_password: true,
            has_key_passphrase: true,
        }
    }

    #[test]
    fn reusable_target_requires_same_destination() {
        let conn = test_connection(22, "password", "");
        assert!(validate_reusable_target(&conn, "10.0.0.1", 22, "root", "password", "").is_ok());
        assert!(
            validate_reusable_target(&conn, "10.0.0.2", 22, "root", "password", "")
                .unwrap_err()
                .contains("重新输入")
        );
        assert!(validate_reusable_target(&conn, "10.0.0.1", 22, "admin", "password", "").is_err());
        assert!(validate_reusable_target(&conn, "10.0.0.1", 22, "root", "key", "").is_err());
    }

    #[test]
    fn reusable_target_checks_port_and_key_path() {
        let bad_port = test_connection(0, "password", "");
        assert!(
            validate_reusable_target(&bad_port, "10.0.0.1", 22, "root", "password", "")
                .unwrap_err()
                .contains("端口")
        );

        let key_conn = test_connection(22, "key", "/keys/a");
        assert!(
            validate_reusable_target(&key_conn, "10.0.0.1", 22, "root", "key", "/keys/a").is_ok()
        );
        assert!(
            validate_reusable_target(&key_conn, "10.0.0.1", 22, "root", "key", "/keys/b")
                .unwrap_err()
                .contains("私钥文件")
        );
    }

    #[test]
    fn describe_encrypted_key_without_passphrase() {
        let msg = describe_key_error("/k", false, false, &Error::KeyIsEncrypted);
        assert!(msg.contains("已加密"));
    }

    #[test]
    fn describe_wrong_passphrase() {
        let msg = describe_key_error("/k", true, true, &Error::CouldNotReadKey);
        assert_eq!(msg, "私钥口令错误，请检查后重试");
    }

    #[test]
    fn describe_encrypted_key_missing_passphrase() {
        let msg = describe_key_error("/k", false, true, &Error::CouldNotReadKey);
        assert!(msg.contains("已加密"));
    }

    #[test]
    fn describe_corrupt_key() {
        let msg = describe_key_error("/k", true, false, &Error::CouldNotReadKey);
        assert!(msg.contains("格式无法识别"));
    }

    #[test]
    fn describe_unsupported_and_io() {
        let e = Error::UnsupportedKeyType {
            key_type_string: "DSA".into(),
            key_type_raw: vec![],
        };
        assert!(describe_key_error("/k", false, false, &e).contains("不支持的私钥格式"));

        let io = Error::IO(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert!(describe_key_error("/k", false, false, &io).contains("权限不足"));
    }

    #[test]
    fn detect_encrypted_headers() {
        assert_eq!(
            detect_encrypted_by_header("-----BEGIN ENCRYPTED PRIVATE KEY-----\nxxx"),
            Some(true)
        );
        assert_eq!(
            detect_encrypted_by_header("Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00"),
            Some(true)
        );
        assert_eq!(
            detect_encrypted_by_header("PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none"),
            Some(false)
        );
        assert_eq!(
            detect_encrypted_by_header(
                "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: aes256-cbc"
            ),
            Some(true)
        );
        assert_eq!(
            detect_encrypted_by_header("-----BEGIN OPENSSH PRIVATE KEY-----\nxxx"),
            None
        );
    }

    #[test]
    fn packet_length_prefix_decodes_printable_text() {
        assert_eq!(
            printable_packet_length_prefix(0x446F_206E).as_deref(),
            Some("Do n")
        );
        assert_eq!(printable_packet_length_prefix(0x0000_000B), None);
        assert_eq!(printable_packet_length_prefix(usize::MAX), None);
    }

    #[test]
    fn describe_non_ssh_packet_size() {
        let msg = describe_handshake_error(&russh::Error::PacketSize(0x446F_206E));
        assert!(msg.contains("不符合 SSH 协议"));
        assert!(msg.contains("Do n"));
        assert!(msg.contains("客户端软件标识"));
    }

    #[test]
    fn describe_version_error() {
        let msg = describe_handshake_error(&russh::Error::Version);
        assert!(msg.contains("无效的 SSH 版本信息"));
    }

    #[test]
    fn describe_no_common_algo_error() {
        let e = russh::Error::NoCommonAlgo {
            kind: russh::AlgorithmKind::Cipher,
            ours: vec!["aes256-ctr".into()],
            theirs: vec!["3des-cbc".into()],
        };
        assert!(describe_handshake_error(&e).contains("加密算法"));
    }
}
