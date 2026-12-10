//! 数据库相关的 Tauri 命令：分组、连接与最近连接的增删改查。

use zeroize::Zeroize;

use crate::key_store::CredentialKind;
use crate::operation_log::{OperationLogDraft, OperationLogger};
use crate::storage::{
    CommandHistoryRow, Connection, ConnectionInput, ConnectionOrder, CredentialStatus, Db, Group,
    RecentConnection, Storage,
};

/// 连接日志展示目标：`名称 (用户名@主机:端口)`。
fn connection_target(name: &str, username: &str, host: &str, port: i64) -> String {
    format!("{name} ({username}@{host}:{port})")
}

fn auth_label(auth_type: &str) -> &'static str {
    if auth_type == "key" {
        "私钥"
    } else {
        "密码"
    }
}

/// 列出更新连接时发生变化的字段（不输出字段值）。
fn changed_fields(before: &Connection, input: &ConnectionInput) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if before.name != input.name {
        changed.push("名称");
    }
    if before.type_ != input.type_ {
        changed.push("类型");
    }
    if before.host != input.host {
        changed.push("主机");
    }
    if before.port != input.port {
        changed.push("端口");
    }
    if before.username != input.username {
        changed.push("用户名");
    }
    if before.remark != input.remark {
        changed.push("备注");
    }
    if before.group_id != input.group_id {
        changed.push("分组");
    }
    if before.auth_type != input.auth_type {
        changed.push("认证方式");
    }
    if before.private_key_path != input.private_key_path {
        changed.push("私钥文件");
    }
    if !input.password.is_empty() && input.auth_type != "key" {
        changed.push("密码");
    }
    if !input.key_passphrase.is_empty() && input.auth_type == "key" {
        changed.push("私钥口令");
    }
    changed
}

/// 命令历史所属连接的日志展示目标；连接已不存在时回退为连接 id。
fn history_target(storage: &Storage, connection_id: &str) -> String {
    storage
        .get_connection(connection_id)
        .ok()
        .flatten()
        .map(|connection| {
            connection_target(
                &connection.name,
                &connection.username,
                &connection.host,
                connection.port,
            )
        })
        .unwrap_or_else(|| connection_id.to_string())
}

/// 列出全部分组（含各自连接）。
#[tauri::command]
pub fn list_groups(state: tauri::State<'_, Db>) -> Result<Vec<Group>, String> {
    let storage = state.0.lock().map_err(|e| e.to_string())?;
    storage.list_groups().map_err(|e| e.to_string())
}

/// 新建分组。
#[tauri::command]
pub fn create_group(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    name: String,
) -> Result<Group, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        logger.log(
            OperationLogDraft::error("connection", "create_group")
                .with_detail("分组名称为空")
                .with_error("分组名称不能为空"),
        );
        return Err("分组名称不能为空".to_string());
    }
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let result = storage.create_group(&name);
    match &result {
        Ok(group) => logger.log(
            OperationLogDraft::info("connection", "create_group")
                .with_target(&group.name)
                .with_detail("新建分组"),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "create_group")
                .with_target(&name)
                .with_detail("新建分组")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 重命名分组。
#[tauri::command]
pub fn rename_group(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    id: String,
    name: String,
) -> Result<(), String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        logger.log(
            OperationLogDraft::error("connection", "rename_group")
                .with_target(&id)
                .with_detail("分组名称为空")
                .with_error("分组名称不能为空"),
        );
        return Err("分组名称不能为空".to_string());
    }
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let old_name = storage.group_name(&id).ok().flatten();
    let result = storage.rename_group(&id, &name);
    let target = old_name.unwrap_or_else(|| id.clone());
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "rename_group")
                .with_target(target)
                .with_detail(format!("重命名为「{name}」")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "rename_group")
                .with_target(target)
                .with_detail(format!("重命名为「{name}」"))
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 删除分组（连带删除其下所有连接）。
#[tauri::command]
pub fn delete_group(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    id: String,
) -> Result<(), String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let name = storage.group_name(&id).ok().flatten();
    let result = storage.delete_group(&id);
    let target = name.unwrap_or_else(|| id.clone());
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "delete_group")
                .with_target(target)
                .with_detail("删除分组及其下所有连接"),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "delete_group")
                .with_target(target)
                .with_detail("删除分组及其下所有连接")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 新建连接。
#[tauri::command]
pub fn create_connection(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    input: ConnectionInput,
) -> Result<Connection, String> {
    let mut input = input;
    let target = connection_target(&input.name, &input.username, &input.host, input.port);
    let auth = auth_label(&input.auth_type);
    let result = {
        let mut storage = state.0.lock().map_err(|e| e.to_string())?;
        storage.create_connection(&input)
    };
    input.password.zeroize();
    input.key_passphrase.zeroize();
    match &result {
        Ok(connection) => logger.log(
            OperationLogDraft::info("connection", "create_connection")
                .with_target(connection_target(
                    &connection.name,
                    &connection.username,
                    &connection.host,
                    connection.port,
                ))
                .with_detail(format!("新建连接（{auth} 认证）")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "create_connection")
                .with_target(target)
                .with_detail(format!("新建连接（{auth} 认证）"))
                .with_error(e),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 更新连接。
#[tauri::command]
pub fn update_connection(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    id: String,
    input: ConnectionInput,
) -> Result<(), String> {
    let mut input = input;
    let target = connection_target(&input.name, &input.username, &input.host, input.port);
    let (before, result) = {
        let mut storage = state.0.lock().map_err(|e| e.to_string())?;
        let before = storage.get_connection(&id).ok().flatten();
        let result = storage.update_connection(&id, &input);
        (before, result)
    };
    let changed = before
        .as_ref()
        .map(|connection| changed_fields(connection, &input))
        .unwrap_or_default();
    input.password.zeroize();
    input.key_passphrase.zeroize();
    let detail = if changed.is_empty() {
        "更新连接（未提交字段变更）".to_string()
    } else {
        format!("更新字段：{}", changed.join("、"))
    };
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "update_connection")
                .with_target(target)
                .with_detail(detail),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "update_connection")
                .with_target(target)
                .with_detail(detail)
                .with_error(e),
        ),
    }
    result
}

/// 检查连接在系统凭据库中的凭据是否仍可用。
#[tauri::command]
pub async fn get_credential_status(
    state: tauri::State<'_, Db>,
    id: String,
) -> Result<Option<CredentialStatus>, String> {
    let (presence, store) = {
        let storage = state.0.lock().map_err(|e| e.to_string())?;
        (
            storage
                .credential_presence(&id)
                .map_err(|e| e.to_string())?,
            storage.credential_store_handle(),
        )
    };
    let Some((password_saved, passphrase_saved)) = presence else {
        return Ok(None);
    };

    let status =
        tauri::async_runtime::spawn_blocking(move || -> Result<CredentialStatus, String> {
            let password_available = if password_saved {
                store
                    .get(CredentialKind::Password, &id)
                    .map_err(|e| e.to_string())?
                    .is_some()
            } else {
                false
            };
            let passphrase_available = if passphrase_saved {
                store
                    .get(CredentialKind::Passphrase, &id)
                    .map_err(|e| e.to_string())?
                    .is_some()
            } else {
                false
            };
            Ok(CredentialStatus {
                password_saved,
                password_available,
                passphrase_saved,
                passphrase_available,
            })
        })
        .await
        .map_err(|e| e.to_string())??;
    Ok(Some(status))
}

/// 删除连接。
#[tauri::command]
pub fn delete_connection(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    id: String,
) -> Result<(), String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let before = storage.get_connection(&id).ok().flatten();
    let result = storage.delete_connection(&id);
    let target = before
        .map(|connection| {
            connection_target(
                &connection.name,
                &connection.username,
                &connection.host,
                connection.port,
            )
        })
        .unwrap_or_else(|| id.clone());
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "delete_connection")
                .with_target(target)
                .with_detail("删除连接"),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "delete_connection")
                .with_target(target)
                .with_detail("删除连接")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 清除所有已保存凭据（系统凭据库 + 数据库口令字段），保留连接记录。
#[tauri::command]
pub fn clear_all_credentials(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
) -> Result<usize, String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let result = storage.clear_all_credentials();
    match &result {
        Ok(count) => logger.log(
            OperationLogDraft::info("security", "clear_credentials")
                .with_target("系统凭据库")
                .with_detail(format!("清除 {count} 条连接的已保存凭据")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("security", "clear_credentials")
                .with_target("系统凭据库")
                .with_error(e),
        ),
    }
    result
}

/// 保存拖拽后的分组顺序、连接归属与连接顺序。
#[tauri::command]
pub fn reorder_tree(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    group_ids: Vec<String>,
    connections: Vec<ConnectionOrder>,
) -> Result<(), String> {
    let detail = format!(
        "调整顺序：分组 {} 个、连接 {} 个",
        group_ids.len(),
        connections.len()
    );
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let result = storage.reorder_tree(&group_ids, &connections);
    match &result {
        Ok(()) => {
            logger.log(OperationLogDraft::info("connection", "reorder_tree").with_detail(detail))
        }
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "reorder_tree")
                .with_detail(detail)
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 列出最近连接（按使用时间倒序，最多 30 条）。
#[tauri::command]
pub fn list_recent(state: tauri::State<'_, Db>) -> Result<Vec<RecentConnection>, String> {
    let storage = state.0.lock().map_err(|e| e.to_string())?;
    storage.list_recent().map_err(|e| e.to_string())
}

/// 清空最近连接记录。
#[tauri::command]
pub fn clear_recent(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
) -> Result<(), String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let result = storage.clear_recent();
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("connection", "clear_recent").with_detail("清空最近连接记录"),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "clear_recent")
                .with_detail("清空最近连接记录")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_setting(state: tauri::State<'_, Db>, key: String) -> Result<Option<String>, String> {
    let storage = state.0.lock().map_err(|e| e.to_string())?;
    storage.get_setting(&key).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_setting(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    key: String,
    value: String,
) -> Result<(), String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let result = storage.set_setting(&key, &value);
    match &result {
        Ok(()) => logger.log(
            OperationLogDraft::info("config", "set_setting")
                .with_target(&key)
                .with_detail(format!("保存设置项：{key}")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("config", "set_setting")
                .with_target(&key)
                .with_detail(format!("保存设置项：{key}"))
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 追加一条命令历史（时间戳由后端生成），返回新记录 id。
#[tauri::command]
pub fn add_command_history(
    state: tauri::State<'_, Db>,
    connection_id: String,
    command: String,
    max_entries: i64,
) -> Result<i64, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    storage
        .add_command_history(&connection_id, &command, ts, max_entries)
        .map_err(|e| e.to_string())
}

/// 查询指定连接最近的命令历史（按时间正序）。
#[tauri::command]
pub fn list_command_history(
    state: tauri::State<'_, Db>,
    connection_id: String,
    limit: i64,
) -> Result<Vec<CommandHistoryRow>, String> {
    let storage = state.0.lock().map_err(|e| e.to_string())?;
    storage
        .list_command_history(&connection_id, limit)
        .map_err(|e| e.to_string())
}

/// 按 id 删除命令历史记录，返回删除条数。
#[tauri::command]
pub fn delete_command_history(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    ids: Vec<i64>,
) -> Result<usize, String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    // 命令文本可能包含敏感信息，日志只记录所属连接与条数
    let target = ids
        .iter()
        .find_map(|id| storage.command_history_connection_id(*id).ok().flatten())
        .map(|connection_id| history_target(&storage, &connection_id))
        .unwrap_or_default();
    let result = storage.delete_command_history(&ids);
    match &result {
        Ok(count) => logger.log(
            OperationLogDraft::info("connection", "delete_command_history")
                .with_target(target)
                .with_detail(format!("删除 {count} 条命令历史")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "delete_command_history")
                .with_target(target)
                .with_detail("删除命令历史")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}

/// 清空命令历史（指定连接，`None` 表示全部连接），返回删除条数。
#[tauri::command]
pub fn clear_command_history(
    state: tauri::State<'_, Db>,
    logger: tauri::State<'_, OperationLogger>,
    connection_id: Option<String>,
) -> Result<usize, String> {
    let mut storage = state.0.lock().map_err(|e| e.to_string())?;
    let target = connection_id
        .as_deref()
        .map(|id| history_target(&storage, id))
        .unwrap_or_else(|| "全部连接".to_string());
    let result = storage.clear_command_history(connection_id.as_deref());
    match &result {
        Ok(count) => logger.log(
            OperationLogDraft::info("connection", "clear_command_history")
                .with_target(target)
                .with_detail(format!("清空命令历史：{count} 条")),
        ),
        Err(e) => logger.log(
            OperationLogDraft::error("connection", "clear_command_history")
                .with_target(target)
                .with_detail("清空命令历史")
                .with_error(e.to_string()),
        ),
    }
    result.map_err(|e| e.to_string())
}
