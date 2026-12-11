//! SSH / SFTP 会话管理模块。
//!
//! 负责维护每个 tab 会话（`SshManager`）的状态，并拆分为以下子模块：
//! - [`connect`]：建立 SSH 连接（认证、打开 shell/SFTP 通道）
//! - [`shell`]：SSH 终端的数据泵（事件转发）与终端命令
//! - [`sftp`]：SFTP 文件操作命令
//! - [`discover`]：`.ssh` 私钥发现

pub mod connect;
pub mod discover;
pub mod sftp;
pub mod shell;

/// 从文件头识别加密私钥（PKCS8 / PKCS5 / PPK）；
/// OpenSSH 格式无法从头部判断（返回 None，由加载结果推断）。
pub(crate) fn detect_encrypted_by_header(content: &str) -> Option<bool> {
    if content.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----") {
        return Some(true);
    }
    if content.contains("Proc-Type: 4,ENCRYPTED") {
        return Some(true);
    }
    if content.trim_start().starts_with("PuTTY-User-Key-File-") {
        for line in content.lines() {
            if let Some(v) = line.strip_prefix("Encryption:") {
                return Some(v.trim() != "none");
            }
        }
        return Some(false);
    }
    None
}

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use russh::client;
use russh_sftp::client::SftpSession;
use tauri::async_runtime::JoinHandle;
use tokio::sync::oneshot;
use tokio::sync::Mutex as AsyncMutex;

use crate::ssh::connect::SshHandler;
use crate::ssh::shell::ChannelWrite;

/// 会话的连接元数据快照（用于操作日志，不含凭据）。
#[derive(Clone)]
pub(crate) struct SessionInfo {
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) session_type: String,
}

impl SessionInfo {
    /// 日志展示目标：`名称 (用户名@主机:端口)`。
    pub(crate) fn label(&self) -> String {
        format!(
            "{} ({}@{}:{})",
            self.name, self.username, self.host, self.port
        )
    }
}

/// 读取会话的连接元数据；会话不存在时返回 None。
pub(crate) fn session_info(state: &SshManager, conn_id: &str) -> Option<SessionInfo> {
    state
        .0
        .lock()
        .ok()?
        .get(conn_id)
        .map(|connection| connection.info.clone())
}

/// 单个 SSH 会话的终端通道句柄。
///
/// - `write`：终端写入端（发送按键输入、调整窗口大小）
/// - `task`：后台数据泵任务（把远端输出转发为前端事件），关闭会话时用于中止
pub(crate) struct SshHandle {
    pub(crate) write: Arc<AsyncMutex<ChannelWrite>>,
    pub(crate) task: JoinHandle<()>,
}

/// 已认证的 SSH 客户端句柄。
pub(crate) type SshSession = client::Handle<SshHandler>;

/// 一个 tab 会话的全部状态：可选 shell 通道与 SFTP 会话。
pub(crate) struct ConnState {
    pub(crate) shell: Option<SshHandle>,
    pub(crate) sftp: Option<Arc<SftpSession>>,
    /// SSH 客户端句柄：系统监控等命令可据此打开独立的 exec 通道，
    /// 避免干扰用户正在使用的终端。
    pub(crate) session: Arc<AsyncMutex<SshSession>>,
    pub(crate) info: SessionInfo,
}

/// 全局会话管理器：以 `conn_id`（前端 tabId）为键维护所有活跃会话。
#[derive(Default)]
pub struct SshManager(pub Arc<Mutex<HashMap<String, ConnState>>>);

/// 主机密钥确认状态：首次连接或指纹变更时，后端等待前端用户决策。
#[derive(Default)]
pub struct HostKeyState {
    /// conn_id → 用户决策发送端（接受 / 拒绝）
    pub(crate) pending: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    /// conn_id → 拒绝原因（供连接错误信息映射）
    pub(crate) rejections: Mutex<HashMap<String, String>>,
}
