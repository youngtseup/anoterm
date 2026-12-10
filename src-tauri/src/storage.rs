//! SQLite 数据层：分组、连接与最近连接的持久化
//!
//! 数据库文件位于应用数据目录（`anoterm.db`），开启 WAL 模式
//! 所有写操作通过立即事务（`Immediate`）保证并发安全

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection as SqliteConnection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{decrypt_legacy_v1, decrypt_legacy_v2, is_encrypted_v1, is_encrypted_v2};
use crate::key_store::{CredentialKind, CredentialStore, KeyringCredentialStore};

/// 数据库凭据列的占位标记：真实凭据保存在系统凭据库
const KEYRING_PASSWORD_MARKER: &str = "keyring:v1";
const KEYRING_PASSPHRASE_MARKER: &str = "keyring:v1";

/// 全局数据库状态（Tauri managed state），内部为互斥的 [`Storage`]
pub struct Db(pub Mutex<Storage>);

/// 连接记录（与数据库表 `connections` 对应，不包含凭据明文/密文）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub remark: String,
    pub group_id: String,
    /// 认证方式：password（默认）| key
    pub auth_type: String,
    /// 私钥文件路径（明文，不复制私钥内容入库）
    pub private_key_path: String,
    /// 是否已保存密码（不向前端返回密文
    pub has_password: bool,
    /// 是否已保存私钥口令（不向前端返回密文
    pub has_key_passphrase: bool,
}

/// 连接及其解密后的认证凭据（仅后端连接流程使用）
pub struct ConnectionAuth {
    pub connection: Connection,
    pub password: String,
    pub key_passphrase: String,
}

impl Drop for ConnectionAuth {
    fn drop(&mut self) {
        self.password.zeroize();
        self.key_passphrase.zeroize();
    }
}

/// 数据库中的连接记录与占位标记（未读取系统凭据库）。
pub struct ConnectionAuthSource {
    pub connection: Connection,
    pub password: String,
    pub key_passphrase: String,
}

/// 已保存凭据在数据库中的标记与实际可用状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub password_saved: bool,
    pub password_available: bool,
    pub passphrase_saved: bool,
    pub passphrase_available: bool,
}

/// 分组（含其下的连接列表）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub connections: Vec<Connection>,
}

/// 新建/更新连接时的输入参数（不含 id）。不实现 Debug，避免打印明文凭据
#[derive(Clone, Deserialize)]
pub struct ConnectionInput {
    pub group_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub password: String,
    pub remark: String,
    #[serde(default = "default_auth_type")]
    pub auth_type: String,
    #[serde(default)]
    pub private_key_path: String,
    #[serde(default)]
    pub key_passphrase: String,
}

/// 认证方式默认值（兼容旧数据/旧前端）
fn default_auth_type() -> String {
    "password".to_string()
}

/// 未分组连接在列表中的虚拟分组 id（仅用于前端展示，不写入 groups 表）
pub const UNGROUPED_GROUP_ID: &str = "__ungrouped__";

/// 拖拽排序时提交的一条连接归属
#[derive(Debug, Clone, Deserialize)]
pub struct ConnectionOrder {
    pub id: String,
    pub group_id: String,
}

/// 最近连接记录（连接快照，连接被删除后仍可展示）
#[derive(Debug, Clone, Serialize)]
pub struct RecentConnection {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub remark: String,
    pub last_used: i64,
}

/// 一条命令历史记录（按连接隔离，内容为终端中实际执行的命令文本）
#[derive(Debug, Clone, Serialize)]
pub struct CommandHistoryRow {
    pub id: i64,
    pub command: String,
    /// Unix 毫秒时间戳
    pub ts: i64,
}

/// SQLite 存储实现
pub struct Storage {
    conn: SqliteConnection,
    credential_store: Arc<dyn CredentialStore>,
}

impl Storage {
    /// 打开（必要时创建）数据库并初始化表结构，随后迁移旧版凭据
    pub fn open(data_dir: &PathBuf) -> Result<Self, String> {
        Self::open_with_store(data_dir, Arc::new(KeyringCredentialStore::new()))
    }

    /// 测试用：使用内存凭据存储，避免读写真实系统凭据库
    #[cfg(test)]
    pub fn open_for_test(data_dir: &PathBuf) -> Result<Self, String> {
        Self::open_with_store(
            data_dir,
            Arc::new(crate::key_store::MemoryCredentialStore::new()),
        )
    }

    /// 凭据库句柄：可在释放数据库锁后继续读取系统凭据。
    pub fn credential_store_handle(&self) -> Arc<dyn CredentialStore> {
        self.credential_store.clone()
    }

    fn open_with_store(
        data_dir: &PathBuf,
        credential_store: Arc<dyn CredentialStore>,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir).ok();
        let path = data_dir.join("anoterm.db");
        let conn = SqliteConnection::open(path).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        // 覆盖删除的数据不残留在空闲页中（对后续更新同样生效）
        let _ = conn.pragma_update(None, "secure_delete", "ON");
        let storage = Self {
            conn,
            credential_store,
        };
        storage.init_schema().map_err(|e| e.to_string())?;
        storage.migrate_secrets()?;
        storage.flush_pending_credential_deletions();
        harden_db_permissions(data_dir, &data_dir.join("anoterm.db"));
        Ok(storage)
    }

    /// 将旧版密码/私钥口令迁移到系统凭据库
    ///
    /// 凭据先写入系统凭据库，全部成功后再用事务更新数据库（只保留占位标记）
    /// 因此中断后可从数据库中的旧值重试，不会丢失凭据。迁移失败会中止启动
    fn migrate_secrets(&self) -> Result<(), String> {
        let rows: Vec<(String, String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, password, key_passphrase FROM connections")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| e.to_string())?
        };

        let needs_legacy_master = rows.iter().any(|(_, password, passphrase)| {
            is_encrypted_v2(password) || is_encrypted_v2(passphrase)
        });
        let legacy_master = if needs_legacy_master {
            crate::key_store::legacy_master_key()?
        } else {
            None
        };
        let mut updates = Vec::new();
        for (id, password, passphrase) in rows {
            let new_password = if password.is_empty() || password == KEYRING_PASSWORD_MARKER {
                password.clone()
            } else if is_encrypted_v2(&password) && legacy_master.is_none() {
                // 旧主密钥已丢失，v2 密文无法恢复；清空并要求重新录入
                String::new()
            } else {
                let plain = Zeroizing::new(
                    decode_legacy_secret(&password, legacy_master.as_ref())
                        .map_err(|e| format!("迁移连接 {id} 的密码失败: {e}"))?,
                );
                if plain.is_empty() {
                    // 旧版即使密码为空也会产生密文，这里不创建无意义的空凭
                    String::new()
                } else {
                    self.credential_store
                        .set(CredentialKind::Password, &id, plain.as_str())
                        .map_err(|e| format!("迁移连接 {id} 的密码到系统凭据库失败: {e}"))?;
                    KEYRING_PASSWORD_MARKER.to_string()
                }
            };

            let new_passphrase = if passphrase.is_empty() || passphrase == KEYRING_PASSPHRASE_MARKER
            {
                passphrase.clone()
            } else if is_encrypted_v2(&passphrase) && legacy_master.is_none() {
                // 旧主密钥已丢失，v2 密文无法恢复；清空并要求重新录入
                String::new()
            } else {
                let plain = Zeroizing::new(
                    decode_legacy_secret(&passphrase, legacy_master.as_ref())
                        .map_err(|e| format!("迁移连接 {id} 的私钥口令失败: {e}"))?,
                );
                if plain.is_empty() {
                    String::new()
                } else {
                    self.credential_store
                        .set(CredentialKind::Passphrase, &id, plain.as_str())
                        .map_err(|e| format!("迁移连接 {id} 的私钥口令到系统凭据库失败: {e}"))?;
                    KEYRING_PASSPHRASE_MARKER.to_string()
                }
            };

            if new_password != password || new_passphrase != passphrase {
                updates.push((id, new_password, new_passphrase));
            }
        }

        if !updates.is_empty() {
            let tx = self
                .conn
                .unchecked_transaction()
                .map_err(|e| e.to_string())?;
            for (id, password, passphrase) in &updates {
                tx.execute(
                    "UPDATE connections SET password = ?1, key_passphrase = ?2 WHERE id = ?3",
                    params![password, passphrase, id],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO settings (key, value) VALUES ('scrub_pending', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }

        // 旧版本遗留的诊断设置已不再使用
        let _ = self.conn.execute(
            "DELETE FROM settings WHERE key IN ('crypto_version', 'password_store')",
            [],
        );
        self.run_pending_scrub()?;
        if legacy_master.is_some() {
            // 所有旧格式凭据已迁移；清理旧主密钥
            let _ = crate::key_store::delete_legacy_master_key();
        }
        Ok(())
    }

    /// 若上次迁移后未完成残留清理，则重试；失败时保留标记等待下次启动
    fn run_pending_scrub(&self) -> Result<(), String> {
        let pending = self
            .get_setting("scrub_pending")
            .map_err(|e| e.to_string())?;
        if pending.as_deref() != Some("1") {
            return Ok(());
        }
        if self
            .conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")
            .is_err()
        {
            return Ok(());
        }
        self.conn
            .execute("DELETE FROM settings WHERE key = 'scrub_pending'", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 建表：groups / connections / recent_connections，并补齐旧库缺失的列
    fn init_schema(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS groups (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                sort_order INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS connections (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                type TEXT NOT NULL DEFAULT 'ssh_sftp',
                host TEXT NOT NULL DEFAULT '',
                port INTEGER NOT NULL DEFAULT 22,
                username TEXT NOT NULL DEFAULT '',
                password TEXT NOT NULL DEFAULT '',
                remark TEXT NOT NULL DEFAULT '',
                group_id TEXT NOT NULL,
                auth_type TEXT NOT NULL DEFAULT 'password',
                private_key_path TEXT NOT NULL DEFAULT '',
                key_passphrase TEXT NOT NULL DEFAULT '',
                sort_order INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS recent_connections (
                connection_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                type TEXT NOT NULL,
                host TEXT NOT NULL,
                port INTEGER NOT NULL DEFAULT 22,
                username TEXT NOT NULL DEFAULT '',
                remark TEXT NOT NULL DEFAULT '',
                last_used INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS known_hosts (
                host TEXT NOT NULL,
                port INTEGER NOT NULL,
                key_type TEXT NOT NULL,
                public_key TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                added_at INTEGER NOT NULL,
                PRIMARY KEY (host, port, key_type)
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS command_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                connection_id TEXT NOT NULL,
                command TEXT NOT NULL,
                ts INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_command_history_conn
                ON command_history(connection_id, id);
            CREATE TABLE IF NOT EXISTS pending_credential_deletions (
                connection_id TEXT PRIMARY KEY
            );",
        )?;
        self.ensure_connection_columns()
    }

    /// 兼容旧库：为 connections 补充后续新增的列（已存在则跳过）
    fn ensure_connection_columns(&self) -> rusqlite::Result<()> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(connections)")?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        let additions = [
            (
                "auth_type",
                "ALTER TABLE connections ADD COLUMN auth_type TEXT NOT NULL DEFAULT 'password'",
            ),
            (
                "private_key_path",
                "ALTER TABLE connections ADD COLUMN private_key_path TEXT NOT NULL DEFAULT ''",
            ),
            (
                "key_passphrase",
                "ALTER TABLE connections ADD COLUMN key_passphrase TEXT NOT NULL DEFAULT ''",
            ),
        ];
        for (name, ddl) in additions {
            if !cols.iter().any(|c| c == name) {
                self.conn.execute_batch(ddl)?;
            }
        }
        Ok(())
    }

    /// 列出全部分组及其连接（一次查询后按 group_id 归组）
    pub fn list_groups(&self) -> rusqlite::Result<Vec<Group>> {
        let mut groups_stmt = self
            .conn
            .prepare("SELECT id, name FROM groups ORDER BY sort_order, name")?;
        let groups: Vec<(String, String)> = groups_stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;

        let mut conns_stmt = self.conn.prepare(
            "SELECT id, name, type, host, port, username, remark, group_id,
                    auth_type, private_key_path, password <> '', key_passphrase <> ''
             FROM connections ORDER BY sort_order, name",
        )?;
        let conns: Vec<Connection> = conns_stmt
            .query_map([], connection_from_row)?
            .collect::<Result<_, _>>()?;

        let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, conn) in conns.iter().enumerate() {
            buckets
                .entry(conn.group_id.clone())
                .or_default()
                .push(index);
        }
        let mut slots: Vec<Option<Connection>> = conns.into_iter().map(Some).collect();

        let mut out: Vec<Group> = groups
            .into_iter()
            .map(|(id, name)| {
                let indices = buckets.remove(&id).unwrap_or_default();
                let connections = indices
                    .into_iter()
                    .filter_map(|index| slots[index].take())
                    .collect();
                Group {
                    id,
                    name,
                    connections,
                }
            })
            .collect();

        // 未归属任何分组的连接集中放在末尾，仅在前端展示
        let remaining: Vec<Connection> = slots.into_iter().flatten().collect();
        if !remaining.is_empty() {
            out.push(Group {
                id: UNGROUPED_GROUP_ID.to_string(),
                name: "未分组".to_string(),
                connections: remaining,
            });
        }
        Ok(out)
    }

    /// 读取分组名称（用于操作日志，不含连接数据）。
    pub fn group_name(&self, id: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT name FROM groups WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
    }

    /// 读取单条连接记录（不含凭据），用于操作日志。
    pub fn get_connection(&self, id: &str) -> rusqlite::Result<Option<Connection>> {
        self.conn
            .query_row(
                "SELECT id, name, type, host, port, username, remark, group_id,
                        auth_type, private_key_path, password <> '', key_passphrase <> ''
                 FROM connections WHERE id = ?1",
                params![id],
                connection_from_row,
            )
            .optional()
    }

    /// 新建分组并返回
    pub fn create_group(&mut self, name: &str) -> rusqlite::Result<Group> {
        let id = Uuid::new_v4().to_string();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sort_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM groups",
            [],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO groups (id, name, sort_order) VALUES (?1, ?2, ?3)",
            params![id, name, sort_order],
        )?;
        tx.commit()?;
        Ok(Group {
            id,
            name: name.to_string(),
            connections: Vec::new(),
        })
    }

    /// 重命名分组
    pub fn rename_group(&mut self, id: &str, name: &str) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE groups SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        tx.commit()
    }

    /// 删除分组（级联删除其下连接）
    pub fn delete_group(&mut self, id: &str) -> rusqlite::Result<()> {
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM connections WHERE group_id = ?1")?;
            let rows = stmt.query_map(params![id], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for conn_id in &ids {
            enqueue_credential_deletion(&tx, conn_id)?;
        }
        tx.execute(
            "DELETE FROM recent_connections
             WHERE connection_id IN (SELECT id FROM connections WHERE group_id = ?1)",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM command_history
             WHERE connection_id IN (SELECT id FROM connections WHERE group_id = ?1)",
            params![id],
        )?;
        tx.execute("DELETE FROM connections WHERE group_id = ?1", params![id])?;
        tx.execute("DELETE FROM groups WHERE id = ?1", params![id])?;
        tx.commit()?;

        // 删除系统凭据；失败时保留待清理记录，下次启动重试
        self.flush_pending_credential_deletions();
        Ok(())
    }

    /// 清理系统凭据库中所有连接密码，并清空数据库口令
    pub fn clear_all_credentials(&mut self) -> Result<usize, String> {
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM connections")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| e.to_string())?
        };

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        for conn_id in &ids {
            enqueue_credential_deletion(&tx, conn_id).map_err(|e| e.to_string())?;
        }
        tx.execute(
            "UPDATE connections SET password = '', key_passphrase = ''",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES ('scrub_pending', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;

        self.flush_pending_credential_deletions();
        self.run_pending_scrub()?;
        Ok(ids.len())
    }

    /// 新建连接并返回记录（密码与私钥口令均写入系统凭据库，失败则中止）
    pub fn create_connection(&mut self, input: &ConnectionInput) -> Result<Connection, String> {
        validate_connection_input(input)?;
        let id = Uuid::new_v4().to_string();
        let store_password = input.auth_type != "key" && !input.password.is_empty();
        let store_passphrase = input.auth_type == "key" && !input.key_passphrase.is_empty();
        let db_password = if store_password {
            self.credential_store
                .set(CredentialKind::Password, &id, &input.password)?;
            KEYRING_PASSWORD_MARKER.to_string()
        } else {
            String::new()
        };
        let db_passphrase = if store_passphrase {
            match self
                .credential_store
                .set(CredentialKind::Passphrase, &id, &input.key_passphrase)
            {
                Ok(()) => KEYRING_PASSPHRASE_MARKER.to_string(),
                Err(e) => {
                    delete_connection_credentials(self.credential_store.as_ref(), &id);
                    return Err(e);
                }
            }
        } else {
            String::new()
        };

        let db_result = (|| -> Result<(), String> {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let sort_order: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM connections WHERE group_id = ?1",
                    params![input.group_id],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO connections
                    (id, name, type, host, port, username, password, remark, group_id,
                     auth_type, private_key_path, key_passphrase, sort_order)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    id,
                    input.name,
                    input.type_,
                    input.host,
                    input.port,
                    input.username,
                    db_password,
                    input.remark,
                    input.group_id,
                    input.auth_type,
                    input.private_key_path,
                    db_passphrase,
                    sort_order,
                ],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())
        })();

        if let Err(e) = db_result {
            delete_connection_credentials(self.credential_store.as_ref(), &id);
            return Err(e);
        }

        Ok(Connection {
            id,
            name: input.name.clone(),
            type_: input.type_.clone(),
            host: input.host.clone(),
            port: input.port,
            username: input.username.clone(),
            remark: input.remark.clone(),
            group_id: input.group_id.clone(),
            auth_type: input.auth_type.clone(),
            private_key_path: input.private_key_path.clone(),
            has_password: !db_password.is_empty(),
            has_key_passphrase: !db_passphrase.is_empty(),
        })
    }

    /// 更新连接字段
    ///
    /// 密码为空时保留原值（前端编辑框掩码提交空值）；非空则写入系统凭据库
    /// 私钥口令为空时保留原值；非空则加密后覆盖
    /// 主机/端口/用户名/认证方式/私钥路径变化时，必须重新输入对应凭据
    /// 避免把旧凭据静默用于新的目标
    pub fn update_connection(&mut self, id: &str, input: &ConnectionInput) -> Result<(), String> {
        validate_connection_input(input)?;

        let current: Option<(String, String, String, i64, String, String, String)> = self
            .conn
            .query_row(
                "SELECT password, key_passphrase, host, port, username, auth_type, private_key_path
                 FROM connections WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((
            cur_password,
            cur_passphrase,
            cur_host,
            cur_port,
            cur_username,
            cur_auth,
            cur_key_path,
        )) = current
        else {
            return Err("连接不存在或已被删除".to_string());
        };

        let password_updated = !input.password.is_empty();
        let passphrase_updated = !input.key_passphrase.is_empty();
        let target_or_auth_changed = input.host != cur_host
            || input.port != cur_port
            || input.username != cur_username
            || input.auth_type != cur_auth;
        let key_path_changed = input.private_key_path != cur_key_path;

        if !password_updated
            && input.auth_type != "key"
            && !cur_password.is_empty()
            && target_or_auth_changed
        {
            return Err("已修改主机、端口、用户名或认证方式，请重新输入密码后再保存".to_string());
        }
        if !passphrase_updated
            && input.auth_type == "key"
            && !cur_passphrase.is_empty()
            && (target_or_auth_changed || key_path_changed)
        {
            return Err(
                "已修改主机、端口、用户名、认证方式或私钥文件，请重新输入私钥口令后再保存"
                    .to_string(),
            );
        }

        let store_password = input.auth_type != "key" && password_updated;
        let store_passphrase = input.auth_type == "key" && passphrase_updated;
        let clear_password = input.auth_type == "key";
        let clear_passphrase = input.auth_type != "key";

        // 读取旧凭据用于失败回滚；随后写入新凭据
        let previous_password = if store_password {
            self.credential_store.get(CredentialKind::Password, id)?
        } else {
            None
        };
        let previous_passphrase = if store_passphrase {
            self.credential_store.get(CredentialKind::Passphrase, id)?
        } else {
            None
        };

        if store_password {
            self.credential_store
                .set(CredentialKind::Password, id, &input.password)?;
        }
        if store_passphrase {
            if let Err(e) =
                self.credential_store
                    .set(CredentialKind::Passphrase, id, &input.key_passphrase)
            {
                if store_password {
                    restore_credential(
                        self.credential_store.as_ref(),
                        CredentialKind::Password,
                        id,
                        previous_password.as_ref(),
                    );
                }
                return Err(e);
            }
        }

        let db_result = (|| -> Result<(), String> {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;

            let password = if clear_password {
                String::new()
            } else if store_password {
                KEYRING_PASSWORD_MARKER.to_string()
            } else {
                cur_password
            };
            let passphrase = if clear_passphrase {
                String::new()
            } else if store_passphrase {
                KEYRING_PASSPHRASE_MARKER.to_string()
            } else {
                cur_passphrase
            };

            let changed = tx
                .execute(
                    "UPDATE connections
                     SET name = ?1, type = ?2, host = ?3, port = ?4, username = ?5, password = ?6,
                         remark = ?7, group_id = ?8, auth_type = ?9, private_key_path = ?10,
                         key_passphrase = ?11
                     WHERE id = ?12",
                    params![
                        input.name,
                        input.type_,
                        input.host,
                        input.port,
                        input.username,
                        password,
                        input.remark,
                        input.group_id,
                        input.auth_type,
                        input.private_key_path,
                        passphrase,
                        id,
                    ],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("连接不存在或已被删除".to_string());
            }
            tx.commit().map_err(|e| e.to_string())
        })();

        if let Err(e) = db_result {
            if store_password {
                restore_credential(
                    self.credential_store.as_ref(),
                    CredentialKind::Password,
                    id,
                    previous_password.as_ref(),
                );
            }
            if store_passphrase {
                restore_credential(
                    self.credential_store.as_ref(),
                    CredentialKind::Passphrase,
                    id,
                    previous_passphrase.as_ref(),
                );
            }
            return Err(e);
        }

        // 认证方式切换后清理不再使用的旧凭据（best-effort）
        if clear_password {
            let _ = self.credential_store.delete(CredentialKind::Password, id);
        }
        if clear_passphrase {
            let _ = self.credential_store.delete(CredentialKind::Passphrase, id);
        }
        Ok(())
    }

    /// 保存拖拽后的树顺序：分组顺序 + 每条连接的目标分组与全局顺序
    pub fn reorder_tree(
        &mut self,
        group_ids: &[String],
        connections: &[ConnectionOrder],
    ) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (index, id) in group_ids.iter().enumerate() {
            tx.execute(
                "UPDATE groups SET sort_order = ?1 WHERE id = ?2",
                params![index as i64, id],
            )?;
        }
        // 连接使用全局递增顺序，list_groups 归组后每组内部相对顺序仍然正
        for (index, connection) in connections.iter().enumerate() {
            tx.execute(
                "UPDATE connections SET group_id = ?1, sort_order = ?2 WHERE id = ?3",
                params![connection.group_id, index as i64, connection.id],
            )?;
        }
        tx.commit()
    }

    /// 读取连接记录与数据库中的凭据占位/旧密文（不访问系统凭据库）。
    pub fn connection_auth_source(&self, id: &str) -> Result<Option<ConnectionAuthSource>, String> {
        self.conn
            .query_row(
                "SELECT id, name, type, host, port, username, remark, group_id,
                        auth_type, private_key_path, password <> '', key_passphrase <> '',
                        password, key_passphrase
                 FROM connections WHERE id = ?1",
                params![id],
                |row| {
                    Ok(ConnectionAuthSource {
                        connection: connection_from_row(row)?,
                        password: row.get(12)?,
                        key_passphrase: row.get(13)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// 凭据在数据库中的标记状态（不访问系统凭据库）。
    pub fn credential_presence(&self, id: &str) -> Result<Option<(bool, bool)>, String> {
        self.conn
            .query_row(
                "SELECT password <> '', key_passphrase <> '' FROM connections WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// 读取连接及其解密后的认证凭据（仅测试使用；生产命令在锁外解析）。
    #[cfg(test)]
    pub fn connection_auth(&self, id: &str) -> Result<Option<ConnectionAuth>, String> {
        let Some(source) = self.connection_auth_source(id)? else {
            return Ok(None);
        };
        resolve_connection_auth(source, self.credential_store.as_ref()).map(Some)
    }

    /// 删除连接，并排队清理系统凭据库中对应的密码
    pub fn delete_connection(&mut self, id: &str) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue_credential_deletion(&tx, id)?;
        tx.execute(
            "DELETE FROM recent_connections WHERE connection_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM command_history WHERE connection_id = ?1",
            params![id],
        )?;
        tx.execute("DELETE FROM connections WHERE id = ?1", params![id])?;
        tx.commit()?;
        self.flush_pending_credential_deletions();
        Ok(())
    }

    /// 处理待清理的系统凭据；删除失败时保留记录供下次启动重试
    fn flush_pending_credential_deletions(&self) {
        let ids: Vec<String> = match self
            .conn
            .prepare("SELECT connection_id FROM pending_credential_deletions")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            }) {
            Ok(ids) => ids,
            Err(_) => return,
        };

        for id in ids {
            let password_ok = self
                .credential_store
                .delete(CredentialKind::Password, &id)
                .is_ok();
            let passphrase_ok = self
                .credential_store
                .delete(CredentialKind::Passphrase, &id)
                .is_ok();
            if password_ok && passphrase_ok {
                let _ = self.conn.execute(
                    "DELETE FROM pending_credential_deletions WHERE connection_id = ?1",
                    params![id],
                );
            }
        }
    }

    /// 读取已保存的主机公钥（public_key, fingerprint）
    pub fn get_known_host(
        &self,
        host: &str,
        port: u16,
        key_type: &str,
    ) -> rusqlite::Result<Option<(String, String)>> {
        self.conn
            .query_row(
                "SELECT public_key, fingerprint FROM known_hosts
                 WHERE host = ?1 AND port = ?2 AND key_type = ?3",
                params![host, port as i64, key_type],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    }

    /// 保存/更新主机公钥（首次信任或密钥变更后更新）
    pub fn upsert_known_host(
        &self,
        host: &str,
        port: u16,
        key_type: &str,
        public_key: &str,
        fingerprint: &str,
    ) -> rusqlite::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.conn.execute(
            "INSERT INTO known_hosts (host, port, key_type, public_key, fingerprint, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(host, port, key_type) DO UPDATE SET
                public_key = excluded.public_key,
                fingerprint = excluded.fingerprint,
                added_at = excluded.added_at",
            params![host, port as i64, key_type, public_key, fingerprint, now],
        )?;
        Ok(())
    }

    /// 记录一次连接：按连接 id UPSERT（已存在则刷新时间与快照）
    #[allow(clippy::too_many_arguments)]
    pub fn record_recent(
        &mut self,
        id: &str,
        name: &str,
        type_: &str,
        host: &str,
        port: i64,
        username: &str,
        remark: &str,
    ) -> rusqlite::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO recent_connections
                (connection_id, name, type, host, port, username, remark, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(connection_id) DO UPDATE SET
                name = excluded.name,
                type = excluded.type,
                host = excluded.host,
                port = excluded.port,
                username = excluded.username,
                remark = excluded.remark,
                last_used = excluded.last_used",
            params![id, name, type_, host, port, username, remark, now],
        )?;
        tx.commit()
    }

    /// 列出最近连接（按使用时间倒序，最多 30 条）
    pub fn list_recent(&self) -> rusqlite::Result<Vec<RecentConnection>> {
        let mut stmt = self.conn.prepare(
            "SELECT connection_id, name, type, host, port, username, remark, last_used
             FROM recent_connections
             ORDER BY last_used DESC
             LIMIT 30",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RecentConnection {
                id: row.get(0)?,
                name: row.get(1)?,
                type_: row.get(2)?,
                host: row.get(3)?,
                port: row.get(4)?,
                username: row.get(5)?,
                remark: row.get(6)?,
                last_used: row.get(7)?,
            })
        })?;
        rows.collect()
    }

    /// 清空最近连接记录
    pub fn clear_recent(&mut self) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM recent_connections", [])?;
        tx.commit()
    }

    /// 追加一条命令历史，并按连接裁剪到上限（超出时删除最早的记录），返回新记录 id
    pub fn add_command_history(
        &mut self,
        connection_id: &str,
        command: &str,
        ts: i64,
        max_entries: i64,
    ) -> rusqlite::Result<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO command_history (connection_id, command, ts) VALUES (?1, ?2, ?3)",
            params![connection_id, command, ts],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM command_history
             WHERE connection_id = ?1 AND id NOT IN (
                 SELECT id FROM command_history WHERE connection_id = ?1
                 ORDER BY id DESC LIMIT ?2
             )",
            params![connection_id, max_entries.max(1)],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// 列出指定连接最近的命令历史（按执行时间正序）
    pub fn list_command_history(
        &self,
        connection_id: &str,
        limit: i64,
    ) -> rusqlite::Result<Vec<CommandHistoryRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, command, ts FROM command_history
             WHERE connection_id = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )?;
        let mut rows = stmt
            .query_map(params![connection_id, limit.max(1)], |row| {
                Ok(CommandHistoryRow {
                    id: row.get(0)?,
                    command: row.get(1)?,
                    ts: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// 按 id 删除命令历史记录，返回删除条数
    pub fn delete_command_history(&mut self, ids: &[i64]) -> rusqlite::Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut removed = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM command_history WHERE id = ?1")?;
            for id in ids {
                removed += stmt.execute(params![id])?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// 清空命令历史：指定连接（`None` 表示全部连接），返回删除条数
    pub fn clear_command_history(
        &mut self,
        connection_id: Option<&str>,
    ) -> rusqlite::Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = match connection_id {
            Some(id) => tx.execute(
                "DELETE FROM command_history WHERE connection_id = ?1",
                params![id],
            )?,
            None => tx.execute("DELETE FROM command_history", [])?,
        };
        tx.commit()?;
        Ok(removed)
    }

    /// 读取命令历史记录所属的连接 id（用于操作日志，不读取命令内容）
    pub fn command_history_connection_id(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT connection_id FROM command_history WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn get_setting(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_setting(&mut self, key: &str, value: &str) -> rusqlite::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        tx.commit()
    }
}

/// 校验连接输入（后端兜底，避免绕过前端写入非法数据）
fn validate_connection_input(input: &ConnectionInput) -> Result<(), String> {
    if input.name.trim().is_empty() {
        return Err("连接名称不能为空".to_string());
    }
    if !(1..=65535).contains(&input.port) {
        return Err(format!("端口必须在 1-65535 之间（当前 {}）", input.port));
    }
    Ok(())
}

/// 将连接 ID 加入待清理队列，与数据库删除处于同一事务
fn enqueue_credential_deletion(
    tx: &rusqlite::Transaction<'_>,
    connection_id: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO pending_credential_deletions (connection_id) VALUES (?1)",
        params![connection_id],
    )?;
    Ok(())
}

/// 限制 Unix 下数据库目录与文件的访问权限
#[cfg(unix)]
fn harden_db_permissions(data_dir: &Path, db_path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fn set(path: &Path, mode: u32) {
        if let Ok(md) = std::fs::metadata(path) {
            let mut perms = md.permissions();
            perms.set_mode(mode);
            let _ = std::fs::set_permissions(path, perms);
        }
    }

    set(data_dir, 0o700);
    set(db_path, 0o600);
    for suffix in ["-wal", "-shm"] {
        set(
            &PathBuf::from(format!("{}{suffix}", db_path.display())),
            0o600,
        );
    }
}

#[cfg(not(unix))]
fn harden_db_permissions(_data_dir: &Path, _db_path: &Path) {}

/// 按认证方式解析系统凭据库中的密码/私钥口令。
///
/// 该函数不持有数据库锁，供连接命令在释放 `Db` 互斥锁后调用。
pub(crate) fn resolve_connection_auth(
    source: ConnectionAuthSource,
    credential_store: &dyn CredentialStore,
) -> Result<ConnectionAuth, String> {
    let ConnectionAuthSource {
        connection,
        password,
        key_passphrase,
    } = source;
    let id = &connection.id;
    let password = if connection.auth_type == "key" || password.is_empty() {
        String::new()
    } else if password == KEYRING_PASSWORD_MARKER {
        credential_store
            .get(CredentialKind::Password, id)?
            .ok_or_else(|| "系统凭据库中未找到该连接的密码，请重新输入并保存".to_string())?
    } else {
        let legacy = if is_encrypted_v2(&password) {
            crate::key_store::legacy_master_key()?
        } else {
            None
        };
        decode_legacy_secret(&password, legacy.as_ref())?
    };
    let key_passphrase = if connection.auth_type != "key" || key_passphrase.is_empty() {
        String::new()
    } else if key_passphrase == KEYRING_PASSPHRASE_MARKER {
        credential_store
            .get(CredentialKind::Passphrase, id)?
            .ok_or_else(|| "系统凭据库中未找到该连接的私钥口令，请重新输入并保存".to_string())?
    } else {
        let legacy = if is_encrypted_v2(&key_passphrase) {
            crate::key_store::legacy_master_key()?
        } else {
            None
        };
        decode_legacy_secret(&key_passphrase, legacy.as_ref())?
    };
    Ok(ConnectionAuth {
        connection,
        password,
        key_passphrase,
    })
}

/// 将查询结果映射为对外连接记录（列顺序需与调用方 SELECT 一致）
fn connection_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Connection> {
    Ok(Connection {
        id: row.get(0)?,
        name: row.get(1)?,
        type_: row.get(2)?,
        host: row.get(3)?,
        port: row.get(4)?,
        username: row.get(5)?,
        remark: row.get(6)?,
        group_id: row.get(7)?,
        auth_type: row.get(8)?,
        private_key_path: row.get(9)?,
        has_password: row.get(10)?,
        has_key_passphrase: row.get(11)?,
    })
}

/// 解密旧版凭据：v2 用旧主密钥，v1 用内置密钥，无前缀按明文处理
fn decode_legacy_secret(stored: &str, legacy_master: Option<&[u8; 32]>) -> Result<String, String> {
    if is_encrypted_v2(stored) {
        let key = legacy_master
            .ok_or_else(|| "旧主密钥不存在，无法解密旧版凭据，请重新录入".to_string())?;
        decrypt_legacy_v2(stored, key)
    } else if is_encrypted_v1(stored) {
        decrypt_legacy_v1(stored)
    } else if stored.starts_with("enc:") {
        Err("未知的凭据格式，请重新录入".to_string())
    } else {
        Ok(stored.to_string())
    }
}

/// 清理连接在系统凭据库中的全部凭据（best-effort）
fn delete_connection_credentials(store: &dyn CredentialStore, id: &str) {
    let _ = store.delete(CredentialKind::Password, id);
    let _ = store.delete(CredentialKind::Passphrase, id);
}

/// 写数据库失败时恢复旧凭据；没有旧值时删除新值
fn restore_credential(
    store: &dyn CredentialStore,
    kind: CredentialKind,
    id: &str,
    previous: Option<&String>,
) {
    match previous {
        Some(old) => {
            let _ = store.set(kind, id, old);
        }
        None => {
            let _ = store.delete(kind, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旧版库（无认证相关列）打开时自动补齐列并读出默认值；
    /// 私钥口令更新：非空写入系统凭据库，空提交保留原值
    #[test]
    fn open_migrates_legacy_schema_and_updates_secrets() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // 构造旧版 schema
        {
            let conn = SqliteConnection::open(dir.join("anoterm.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE connections (
                     id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL DEFAULT 'ssh_sftp',
                     host TEXT NOT NULL DEFAULT '', port INTEGER NOT NULL DEFAULT 22,
                     username TEXT NOT NULL DEFAULT '', password TEXT NOT NULL DEFAULT '',
                     remark TEXT NOT NULL DEFAULT '', group_id TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE recent_connections (
                     connection_id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
                     host TEXT NOT NULL, port INTEGER NOT NULL DEFAULT 22, username TEXT NOT NULL DEFAULT '',
                     remark TEXT NOT NULL DEFAULT '', last_used INTEGER NOT NULL);
                 INSERT INTO groups (id, name) VALUES ('g1', '默认');
                 INSERT INTO connections (id, name, group_id) VALUES ('c1', '旧连接', 'g1');",
            )
            .unwrap();
        }

        let mut storage = Storage::open_for_test(&dir).unwrap();

        // 旧连接读出默认
        let groups = storage.list_groups().unwrap();
        assert_eq!(groups.len(), 1);
        let legacy = &groups[0].connections[0];
        assert_eq!(legacy.auth_type, "password");
        assert_eq!(legacy.private_key_path, "");
        assert!(!legacy.has_password);
        assert!(!legacy.has_key_passphrase);

        // 更新为私钥认证并设置口令 → 写入系统凭据库
        let input = ConnectionInput {
            group_id: "g1".into(),
            name: "新名字".into(),
            type_: "ssh".into(),
            host: "127.0.0.1".into(),
            port: 2222,
            username: "root".into(),
            password: String::new(),
            remark: String::new(),
            auth_type: "key".into(),
            private_key_path: "/keys/id_ed25519".into(),
            key_passphrase: "secret".into(),
        };
        storage.update_connection("c1", &input).unwrap();
        let updated = &storage.list_groups().unwrap()[0].connections[0];
        assert_eq!(updated.auth_type, "key");
        assert_eq!(updated.private_key_path, "/keys/id_ed25519");
        assert!(updated.has_key_passphrase);
        assert!(!updated.has_password);

        let stored: String = storage
            .conn
            .query_row(
                "SELECT key_passphrase FROM connections WHERE id = 'c1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, KEYRING_PASSPHRASE_MARKER);
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Passphrase, "c1")
                .unwrap(),
            Some("secret".to_string())
        );
        let auth = storage.connection_auth("c1").unwrap().unwrap();
        assert_eq!(auth.key_passphrase, "secret");

        // 口令留空提交 → 保留原值（掩码语义）
        let input2 = ConnectionInput {
            key_passphrase: String::new(),
            password: String::new(),
            ..input
        };
        storage.update_connection("c1", &input2).unwrap();
        let kept = &storage.list_groups().unwrap()[0].connections[0];
        assert!(kept.has_key_passphrase);
        assert_eq!(
            storage
                .connection_auth("c1")
                .unwrap()
                .unwrap()
                .key_passphrase,
            "secret"
        );

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 旧版密文与遗留明文在启动时统一迁移到系统凭据库
    #[test]
    fn migrates_legacy_ciphertext_and_plaintext() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-migrate-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let legacy_password = crate::crypto::encrypt_legacy_v1_for_test("old-password");
        {
            let storage = Storage::open_for_test(&dir).unwrap();
            storage
                .conn
                .execute("INSERT INTO groups (id, name) VALUES ('g1', '默认')", [])
                .unwrap();
            storage
                .conn
                .execute(
                    "INSERT INTO connections
                        (id, name, group_id, password, key_passphrase, auth_type)
                     VALUES
                        ('c1', '旧密码', 'g1', ?1, '', 'password'),
                        ('c2', '旧口令', 'g1', '', ?2, 'key')",
                    params![legacy_password, "plain-passphrase"],
                )
                .unwrap();
        }

        let storage = Storage::open_for_test(&dir).unwrap();
        let (password, passphrase): (String, String) = storage
            .conn
            .query_row(
                "SELECT password, key_passphrase FROM connections WHERE id = 'c2'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(password, "");
        assert_eq!(passphrase, KEYRING_PASSPHRASE_MARKER);
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, "c1")
                .unwrap(),
            Some("old-password".to_string())
        );
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Passphrase, "c2")
                .unwrap(),
            Some("plain-passphrase".to_string())
        );

        let password_auth = storage.connection_auth("c1").unwrap().unwrap();
        assert_eq!(password_auth.password, "old-password");
        assert_eq!(password_auth.key_passphrase, "");
        let key_auth = storage.connection_auth("c2").unwrap().unwrap();
        assert_eq!(key_auth.password, "");
        assert_eq!(key_auth.key_passphrase, "plain-passphrase");
        let conns = &storage.list_groups().unwrap()[0].connections;
        assert!(conns
            .iter()
            .any(|conn| conn.id == "c1" && conn.has_password));
        assert!(conns
            .iter()
            .any(|conn| conn.id == "c2" && conn.has_key_passphrase));

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 密码写入系统凭据库，数据库仅保留标记；更新/删除同步维护凭据
    #[test]
    fn password_uses_credential_store() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-pwstore-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();

        let input = ConnectionInput {
            group_id: group.id.clone(),
            name: "测试".into(),
            type_: "ssh".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "root".into(),
            password: "first-password".into(),
            remark: String::new(),
            auth_type: "password".into(),
            private_key_path: String::new(),
            key_passphrase: String::new(),
        };
        let created = storage.create_connection(&input).unwrap();
        assert!(created.has_password);
        let stored: String = storage
            .conn
            .query_row(
                "SELECT password FROM connections WHERE id = ?1",
                params![created.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, KEYRING_PASSWORD_MARKER);
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "first-password"
        );

        // 空密码提交 → 保留原值
        let keep = ConnectionInput {
            password: String::new(),
            ..input.clone()
        };
        storage.update_connection(&created.id, &keep).unwrap();
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "first-password"
        );

        // 新密码写入凭据库
        let change = ConnectionInput {
            password: "second-password".into(),
            ..input
        };
        storage.update_connection(&created.id, &change).unwrap();
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "second-password"
        );

        // 删除连接同步清理凭据
        storage.delete_connection(&created.id).unwrap();
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, &created.id)
                .unwrap(),
            None
        );

        storage.delete_group(&group.id).unwrap();
        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[derive(Clone, Default)]
    struct FlakyCredentialStore {
        inner: std::sync::Arc<FlakyCredentialStoreInner>,
    }

    #[derive(Default)]
    struct FlakyCredentialStoreInner {
        map: std::sync::Mutex<std::collections::HashMap<(CredentialKind, String), String>>,
        fail_delete: std::sync::atomic::AtomicBool,
    }

    impl CredentialStore for FlakyCredentialStore {
        fn set(
            &self,
            kind: CredentialKind,
            connection_id: &str,
            secret: &str,
        ) -> Result<(), String> {
            self.inner
                .map
                .lock()
                .map_err(|e| e.to_string())?
                .insert((kind, connection_id.to_string()), secret.to_string());
            Ok(())
        }

        fn get(&self, kind: CredentialKind, connection_id: &str) -> Result<Option<String>, String> {
            Ok(self
                .inner
                .map
                .lock()
                .map_err(|e| e.to_string())?
                .get(&(kind, connection_id.to_string()))
                .cloned())
        }

        fn delete(&self, kind: CredentialKind, connection_id: &str) -> Result<(), String> {
            if self
                .inner
                .fail_delete
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("模拟凭据库删除失败".to_string());
            }
            self.inner
                .map
                .lock()
                .map_err(|e| e.to_string())?
                .remove(&(kind, connection_id.to_string()));
            Ok(())
        }
    }

    fn sample_input(group_id: &str) -> ConnectionInput {
        ConnectionInput {
            group_id: group_id.to_string(),
            name: "测试连接".into(),
            type_: "ssh".into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            password: "password".into(),
            remark: String::new(),
            auth_type: "password".into(),
            private_key_path: String::new(),
            key_passphrase: String::new(),
        }
    }

    #[test]
    fn update_missing_connection_does_not_create_credential() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-missing-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();

        let err = storage
            .update_connection("missing", &sample_input("g1"))
            .unwrap_err();
        assert!(err.contains("不存在"));
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, "missing")
                .unwrap(),
            None
        );

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn target_change_requires_reentry_and_validates_port() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-target-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let input = sample_input(&group.id);
        let created = storage.create_connection(&input).unwrap();

        let changed_target = ConnectionInput {
            host: "10.0.0.2".into(),
            password: String::new(),
            ..input.clone()
        };
        let err = storage
            .update_connection(&created.id, &changed_target)
            .unwrap_err();
        assert!(err.contains("重新输入密码"));
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "password"
        );
        let host: String = storage
            .conn
            .query_row(
                "SELECT host FROM connections WHERE id = ?1",
                params![created.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(host, "10.0.0.1");

        let new_password = ConnectionInput {
            password: "new-password".into(),
            ..changed_target
        };
        storage
            .update_connection(&created.id, &new_password)
            .unwrap();
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "new-password"
        );

        let invalid_port = ConnectionInput {
            port: 0,
            ..new_password
        };
        assert!(storage
            .update_connection(&created.id, &invalid_port)
            .unwrap_err()
            .contains("端口"));

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn connection_auth_ignores_unused_credentials() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-authfields-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();

        let password_conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        storage
            .conn
            .execute(
                "UPDATE connections SET key_passphrase = 'enc:v1:broken' WHERE id = ?1",
                params![password_conn.id],
            )
            .unwrap();
        assert_eq!(
            storage
                .connection_auth(&password_conn.id)
                .unwrap()
                .unwrap()
                .password,
            "password"
        );

        let key_input = ConnectionInput {
            password: String::new(),
            auth_type: "key".into(),
            private_key_path: "/tmp/id_ed25519".into(),
            key_passphrase: "key-passphrase".into(),
            ..sample_input(&group.id)
        };
        let key_conn = storage.create_connection(&key_input).unwrap();
        storage
            .credential_store
            .delete(CredentialKind::Password, &key_conn.id)
            .unwrap();
        let auth = storage.connection_auth(&key_conn.id).unwrap().unwrap();
        assert_eq!(auth.password, "");
        assert_eq!(auth.key_passphrase, "key-passphrase");

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn migration_skips_empty_legacy_password_and_scrubs() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-empty-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty_cipher = crate::crypto::encrypt_legacy_v1_for_test("");
        {
            let storage = Storage::open_for_test(&dir).unwrap();
            storage
                .conn
                .execute("INSERT INTO groups (id, name) VALUES ('g1', '默认')", [])
                .unwrap();
            storage
                .conn
                .execute(
                    "INSERT INTO connections
                        (id, name, group_id, password, auth_type)
                     VALUES ('c1', '空密码', 'g1', ?1, 'password')",
                    params![empty_cipher],
                )
                .unwrap();
        }

        let storage = Storage::open_for_test(&dir).unwrap();
        let password: String = storage
            .conn
            .query_row(
                "SELECT password FROM connections WHERE id = 'c1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(password, "");
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, "c1")
                .unwrap(),
            None
        );
        assert_eq!(storage.get_setting("scrub_pending").unwrap(), None);
        let conn = &storage.list_groups().unwrap()[0].connections[0];
        assert!(!conn.has_password);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pending_scrub_retries_on_open() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-scrub-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let mut storage = Storage::open_for_test(&dir).unwrap();
            storage.set_setting("scrub_pending", "1").unwrap();
        }

        let storage = Storage::open_for_test(&dir).unwrap();
        assert_eq!(storage.get_setting("scrub_pending").unwrap(), None);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_secret_prefix_is_rejected() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-prefix-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let storage = Storage::open_for_test(&dir).unwrap();
            storage
                .conn
                .execute("INSERT INTO groups (id, name) VALUES ('g1', '默认')", [])
                .unwrap();
            storage
                .conn
                .execute(
                    "INSERT INTO connections (id, name, group_id, password)
                     VALUES ('c1', '未知格式', 'g1', 'enc:v9:broken')",
                    [],
                )
                .unwrap();
        }

        let err = match Storage::open_for_test(&dir) {
            Ok(_) => panic!("未知格式应导致迁移失败"),
            Err(e) => e,
        };
        assert!(err.contains("迁移连接 c1 的密码失败"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clear_all_credentials_clears_store_and_markers() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-clearall-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let password_conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        let key_conn = storage
            .create_connection(&ConnectionInput {
                password: String::new(),
                auth_type: "key".into(),
                private_key_path: "/tmp/id_ed25519".into(),
                key_passphrase: "key-passphrase".into(),
                ..sample_input(&group.id)
            })
            .unwrap();

        let count = storage.clear_all_credentials().unwrap();
        assert_eq!(count, 2);
        for id in [&password_conn.id, &key_conn.id] {
            for kind in [CredentialKind::Password, CredentialKind::Passphrase] {
                assert_eq!(storage.credential_store.get(kind, id).unwrap(), None);
            }
        }
        let (password, passphrase): (String, String) = storage
            .conn
            .query_row(
                "SELECT password, key_passphrase FROM connections WHERE id = ?1",
                params![password_conn.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(password.is_empty());
        assert!(passphrase.is_empty());
        for conn in storage
            .list_groups()
            .unwrap()
            .into_iter()
            .flat_map(|group| group.connections)
        {
            assert!(!conn.has_password);
            assert!(!conn.has_key_passphrase);
        }
        assert_eq!(storage.get_setting("scrub_pending").unwrap(), None);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_required_credential_returns_error() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-missingcred-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();

        let password_conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        assert_eq!(
            storage.credential_presence(&password_conn.id).unwrap(),
            Some((true, false))
        );
        storage
            .credential_store
            .delete(CredentialKind::Password, &password_conn.id)
            .unwrap();
        let err = match storage.connection_auth(&password_conn.id) {
            Ok(_) => panic!("缺少密码应返回错误"),
            Err(e) => e,
        };
        assert!(err.contains("未找到该连接的密码"));

        let key_conn = storage
            .create_connection(&ConnectionInput {
                password: String::new(),
                auth_type: "key".into(),
                private_key_path: "/tmp/id_ed25519".into(),
                key_passphrase: "key-passphrase".into(),
                ..sample_input(&group.id)
            })
            .unwrap();
        assert_eq!(
            storage.credential_presence(&key_conn.id).unwrap(),
            Some((false, true))
        );
        storage
            .credential_store
            .delete(CredentialKind::Passphrase, &key_conn.id)
            .unwrap();
        let err = match storage.connection_auth(&key_conn.id) {
            Ok(_) => panic!("缺少私钥口令应返回错误"),
            Err(e) => e,
        };
        assert!(err.contains("未找到该连接的私钥口令"));

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn changing_auth_type_clears_unused_credential() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-authswitch-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let created = storage.create_connection(&sample_input(&group.id)).unwrap();

        let to_key = ConnectionInput {
            password: String::new(),
            auth_type: "key".into(),
            private_key_path: "/tmp/id_ed25519".into(),
            key_passphrase: "key-passphrase".into(),
            ..sample_input(&group.id)
        };
        storage.update_connection(&created.id, &to_key).unwrap();
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, &created.id)
                .unwrap(),
            None
        );
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Passphrase, &created.id)
                .unwrap(),
            Some("key-passphrase".to_string())
        );
        let conn = &storage.list_groups().unwrap()[0].connections[0];
        assert!(!conn.has_password);
        assert!(conn.has_key_passphrase);

        let to_password = ConnectionInput {
            password: "new-password".into(),
            auth_type: "password".into(),
            private_key_path: String::new(),
            key_passphrase: String::new(),
            ..sample_input(&group.id)
        };
        storage
            .update_connection(&created.id, &to_password)
            .unwrap();
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Passphrase, &created.id)
                .unwrap(),
            None
        );
        assert_eq!(
            storage
                .connection_auth(&created.id)
                .unwrap()
                .unwrap()
                .password,
            "new-password"
        );
        let conn = &storage.list_groups().unwrap()[0].connections[0];
        assert!(conn.has_password);
        assert!(!conn.has_key_passphrase);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn deleting_connections_clears_recent_snapshot() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-recent-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        storage
            .record_recent(
                &conn.id,
                &conn.name,
                &conn.type_,
                &conn.host,
                conn.port,
                &conn.username,
                &conn.remark,
            )
            .unwrap();
        assert_eq!(storage.list_recent().unwrap().len(), 1);
        storage.delete_connection(&conn.id).unwrap();
        assert!(storage.list_recent().unwrap().is_empty());

        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        storage
            .record_recent(
                &conn.id,
                &conn.name,
                &conn.type_,
                &conn.host,
                conn.port,
                &conn.username,
                &conn.remark,
            )
            .unwrap();
        storage.delete_group(&group.id).unwrap();
        assert!(storage.list_recent().unwrap().is_empty());

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn command_history_supports_trim_delete_and_cascade() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-history-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        let other = storage.create_connection(&sample_input(&group.id)).unwrap();

        // 追加并按上限裁剪：只保留最近 3 条（按时间正序返回）
        for (index, command) in ["ls", "pwd", "ls", "ls -la", "whoami"].iter().enumerate() {
            storage
                .add_command_history(&conn.id, command, 1000 + index as i64, 3)
                .unwrap();
        }
        let rows = storage.list_command_history(&conn.id, 100).unwrap();
        let commands: Vec<&str> = rows.iter().map(|row| row.command.as_str()).collect();
        assert_eq!(commands, vec!["ls", "ls -la", "whoami"]);

        // 读取记录所属连接（操作日志用）；不存在的记录返回 None
        assert_eq!(
            storage.command_history_connection_id(rows[0].id).unwrap(),
            Some(conn.id.clone())
        );
        assert_eq!(storage.command_history_connection_id(-1).unwrap(), None);

        // 按 id 删除单条
        assert_eq!(storage.delete_command_history(&[rows[1].id]).unwrap(), 1);
        assert_eq!(
            storage.list_command_history(&conn.id, 100).unwrap().len(),
            2
        );

        // 连接之间互相隔离；按连接清空不影响其他连接
        storage
            .add_command_history(&other.id, "hostname", 2000, 1000)
            .unwrap();
        assert_eq!(
            storage.list_command_history(&other.id, 100).unwrap().len(),
            1
        );
        assert_eq!(storage.clear_command_history(Some(&conn.id)).unwrap(), 2);
        assert!(storage
            .list_command_history(&conn.id, 100)
            .unwrap()
            .is_empty());
        assert_eq!(
            storage.list_command_history(&other.id, 100).unwrap().len(),
            1
        );

        // 删除连接 / 删除分组时级联清理命令历史
        storage.delete_connection(&other.id).unwrap();
        assert!(storage
            .list_command_history(&other.id, 100)
            .unwrap()
            .is_empty());
        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();
        storage
            .add_command_history(&conn.id, "uptime", 3000, 1000)
            .unwrap();
        storage.delete_group(&group.id).unwrap();
        assert_eq!(storage.clear_command_history(None).unwrap(), 0);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_group_cleans_credentials() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-delgroup-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        let group = storage.create_group("默认").unwrap();
        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();

        storage.delete_group(&group.id).unwrap();
        assert_eq!(
            storage
                .credential_store
                .get(CredentialKind::Password, &conn.id)
                .unwrap(),
            None
        );
        let pending: i64 = storage
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pending_credential_deletions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn failed_credential_delete_is_retried() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-retry-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = FlakyCredentialStore::default();
        let mut storage = Storage::open_with_store(&dir, Arc::new(store.clone())).unwrap();
        let group = storage.create_group("默认").unwrap();
        let conn = storage.create_connection(&sample_input(&group.id)).unwrap();

        store
            .inner
            .fail_delete
            .store(true, std::sync::atomic::Ordering::SeqCst);
        storage.delete_connection(&conn.id).unwrap();
        assert_eq!(
            store
                .get(CredentialKind::Password, &conn.id)
                .unwrap()
                .as_deref(),
            Some("password")
        );
        let pending: i64 = storage
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pending_credential_deletions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);

        store
            .inner
            .fail_delete
            .store(false, std::sync::atomic::Ordering::SeqCst);
        storage.flush_pending_credential_deletions();
        assert_eq!(store.get(CredentialKind::Password, &conn.id).unwrap(), None);
        let pending: i64 = storage
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pending_credential_deletions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 未分组连接归入虚拟分组；reorder_tree 持久化分组/连接顺序与归属
    #[test]
    fn reorder_tree_and_ungrouped_listing() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-order-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();
        storage
            .conn
            .execute_batch(
                "INSERT INTO groups (id, name, sort_order) VALUES ('g1', 'A', 0), ('g2', 'B', 1);
                 INSERT INTO connections (id, name, group_id, sort_order) VALUES
                   ('c1', 'one', 'g1', 0), ('c2', 'two', 'g1', 1),
                   ('c3', 'three', 'g2', 0), ('c4', 'four', '', 0);",
            )
            .unwrap();

        let groups = storage.list_groups().unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[2].id, UNGROUPED_GROUP_ID);
        assert_eq!(groups[2].connections[0].id, "c4");

        storage
            .reorder_tree(
                &["g2".to_string(), "g1".to_string()],
                &[
                    ConnectionOrder {
                        id: "c3".into(),
                        group_id: "g1".into(),
                    },
                    ConnectionOrder {
                        id: "c2".into(),
                        group_id: "g1".into(),
                    },
                    ConnectionOrder {
                        id: "c1".into(),
                        group_id: "g2".into(),
                    },
                    ConnectionOrder {
                        id: "c4".into(),
                        group_id: String::new(),
                    },
                ],
            )
            .unwrap();

        let groups = storage.list_groups().unwrap();
        assert_eq!(groups[0].id, "g2");
        assert_eq!(groups[1].id, "g1");
        assert_eq!(groups[0].connections[0].id, "c1");
        assert_eq!(
            groups[1]
                .connections
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c3", "c2"]
        );
        assert_eq!(groups[2].id, UNGROUPED_GROUP_ID);
        assert_eq!(groups[2].connections[0].id, "c4");

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn settings_roundtrip_and_overwrite() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-settings-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = Storage::open_for_test(&dir).unwrap();

        assert_eq!(storage.get_setting("appearance").unwrap(), None);
        storage
            .set_setting("appearance", "{\"activeLightId\":\"a\"}")
            .unwrap();
        assert_eq!(
            storage.get_setting("appearance").unwrap(),
            Some("{\"activeLightId\":\"a\"}".to_string())
        );
        storage.set_setting("appearance", "{}").unwrap();
        assert_eq!(
            storage.get_setting("appearance").unwrap(),
            Some("{}".to_string())
        );

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 使用真实系统凭据库验证 v2 迁移路径（临时数据库与临时主密钥）
    #[test]
    #[ignore = "需要系统凭据库，手动运行 cargo test -- --ignored"]
    fn migrates_legacy_v2_with_keyring() {
        use base64::Engine as _;

        let dir = std::env::temp_dir().join(format!("anoterm-test-v2-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let storage = Storage::open_for_test(&dir).unwrap();
            storage
                .conn
                .execute_batch(
                    "INSERT INTO groups (id, name) VALUES ('g1', '默认');
                     INSERT INTO connections (id, name, group_id, auth_type)
                     VALUES ('c1', 'v2密码', 'g1', 'password'),
                            ('c2', 'v2口令', 'g1', 'key');",
                )
                .unwrap();
        }

        let master = [7u8; 32];
        let entry = keyring::Entry::new("top.youngtse.anoterm.dev", "master-key-v1").unwrap();
        entry
            .set_password(&base64::engine::general_purpose::STANDARD.encode(master))
            .unwrap();
        let v2_password = crate::crypto::encrypt_legacy_v2_for_test("password-v2", &master);
        let v2_passphrase = crate::crypto::encrypt_legacy_v2_for_test("passphrase-v2", &master);
        {
            let conn = SqliteConnection::open(dir.join("anoterm.db")).unwrap();
            conn.execute(
                "UPDATE connections SET password = ?1 WHERE id = 'c1'",
                params![v2_password],
            )
            .unwrap();
            conn.execute(
                "UPDATE connections SET key_passphrase = ?1 WHERE id = 'c2'",
                params![v2_passphrase],
            )
            .unwrap();
        }

        let storage = Storage::open(&dir).unwrap();
        let password = storage.connection_auth("c1").unwrap().unwrap();
        assert_eq!(password.password, "password-v2");
        let passphrase = storage.connection_auth("c2").unwrap().unwrap();
        assert_eq!(passphrase.key_passphrase, "passphrase-v2");
        assert!(crate::key_store::legacy_master_key().unwrap().is_none());

        let _ = storage
            .credential_store
            .delete(CredentialKind::Password, "c1");
        let _ = storage
            .credential_store
            .delete(CredentialKind::Passphrase, "c2");
        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 使用真实开发数据库验证系统凭据库可解密（不输出凭据内容）
    #[test]
    #[ignore = "读取真实开发数据库与系统凭据库，手动运行 cargo test -- --ignored"]
    fn decrypt_real_dev_db_smoke() {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let dir = PathBuf::from(appdata).join("top.youngtse.anoterm.dev");
        if !dir.join("anoterm.db").is_file() {
            return;
        }

        let storage = Storage::open(&dir).unwrap();
        let names: Vec<String> = storage
            .list_groups()
            .unwrap()
            .into_iter()
            .flat_map(|group| group.connections)
            .filter(|conn| match conn.auth_type.as_str() {
                "key" => conn.has_key_passphrase,
                _ => conn.has_password,
            })
            .map(|conn| {
                let auth = storage.connection_auth(&conn.id).unwrap().unwrap();
                if conn.auth_type == "key" {
                    assert!(!auth.key_passphrase.is_empty());
                } else {
                    assert!(!auth.password.is_empty());
                }
                conn.id
            })
            .collect();
        println!("decrypted credentials for {} connections", names.len());
        assert!(!names.is_empty());
    }

    /// known_hosts：保存后可读取；同键再次保存时更新公钥与指纹
    #[test]
    fn known_hosts_upsert_and_get() {
        let dir = std::env::temp_dir().join(format!("anoterm-test-kh-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage::open_for_test(&dir).unwrap();

        assert_eq!(
            storage.get_known_host("h", 22, "ssh-ed25519").unwrap(),
            None
        );
        storage
            .upsert_known_host("h", 22, "ssh-ed25519", "KEY1", "SHA256:a")
            .unwrap();
        assert_eq!(
            storage.get_known_host("h", 22, "ssh-ed25519").unwrap(),
            Some(("KEY1".to_string(), "SHA256:a".to_string()))
        );
        storage
            .upsert_known_host("h", 22, "ssh-ed25519", "KEY2", "SHA256:b")
            .unwrap();
        assert_eq!(
            storage.get_known_host("h", 22, "ssh-ed25519").unwrap(),
            Some(("KEY2".to_string(), "SHA256:b".to_string()))
        );

        drop(storage);
        std::fs::remove_dir_all(&dir).ok();
    }
}
