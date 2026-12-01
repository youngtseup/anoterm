//! 系统凭据库：连接密码与私钥口令。
//!
//! Windows 使用凭据管理器（Credential Manager），macOS 使用 Keychain，
//! Linux 使用 Secret Service。数据库只保存占位标记，真实凭据不落库。
//!
//! 旧版本使用内置/主密钥加密（`enc:v1` / `enc:v2`），启动迁移时读取
//! 旧主密钥解密后写入系统凭据库，随后删除旧主密钥条目。

use base64::Engine as _;
use zeroize::Zeroizing;

/// 正式构建的凭据库服务名（与 Tauri identifier 一致）。
const SERVICE_RELEASE: &str = "top.youngtse.anoterm";
/// 开发构建使用独立服务名，避免与正式数据共用凭据。
const SERVICE_DEV: &str = "top.youngtse.anoterm.dev";
/// 旧版主密钥条目名（仅迁移 `enc:v2` 数据时读取）。
const LEGACY_MASTER_ACCOUNT: &str = "master-key-v1";

fn service_name() -> &'static str {
    if cfg!(debug_assertions) {
        SERVICE_DEV
    } else {
        SERVICE_RELEASE
    }
}

/// 凭据类型：连接密码 / 私钥口令。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialKind {
    Password,
    Passphrase,
}

impl CredentialKind {
    fn label(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Passphrase => "passphrase",
        }
    }
}

/// 系统凭据库读写接口。
///
/// 生产环境使用系统凭据库；测试使用内存实现，避免触碰真实凭据。
pub trait CredentialStore: Send + Sync {
    fn set(&self, kind: CredentialKind, connection_id: &str, secret: &str) -> Result<(), String>;
    fn get(&self, kind: CredentialKind, connection_id: &str) -> Result<Option<String>, String>;
    fn delete(&self, kind: CredentialKind, connection_id: &str) -> Result<(), String>;
}

/// 系统凭据库中的连接凭据存储。
pub struct KeyringCredentialStore {
    service: &'static str,
}

impl Default for KeyringCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyringCredentialStore {
    pub fn new() -> Self {
        Self {
            service: service_name(),
        }
    }

    fn entry(&self, kind: CredentialKind, connection_id: &str) -> Result<keyring::Entry, String> {
        let account = format!("connection-{}:{connection_id}", kind.label());
        keyring::Entry::new(self.service, &account).map_err(|e| format!("无法访问系统凭据库: {e}"))
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn set(&self, kind: CredentialKind, connection_id: &str, secret: &str) -> Result<(), String> {
        self.entry(kind, connection_id)?
            .set_password(secret)
            .map_err(|e| format!("无法写入系统凭据库: {e}"))
    }

    fn get(&self, kind: CredentialKind, connection_id: &str) -> Result<Option<String>, String> {
        match self.entry(kind, connection_id)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("读取系统凭据库失败: {e}")),
        }
    }

    fn delete(&self, kind: CredentialKind, connection_id: &str) -> Result<(), String> {
        match self.entry(kind, connection_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("清理系统凭据库失败: {e}")),
        }
    }
}

/// 读取旧版主密钥（仅用于迁移 `enc:v2` 数据）。
pub fn legacy_master_key() -> Result<Option<[u8; 32]>, String> {
    let entry = keyring::Entry::new(service_name(), LEGACY_MASTER_ACCOUNT)
        .map_err(|e| format!("无法访问系统凭据库: {e}"))?;
    match entry.get_password() {
        Ok(encoded) => {
            let encoded = Zeroizing::new(encoded);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded.as_str())
                .map_err(|e| format!("旧主密钥格式非法: {e}"))?;
            let len = bytes.len();
            let key: [u8; 32] = bytes
                .try_into()
                .map_err(|_| format!("旧主密钥长度非法（需要 32 字节，实际 {len} 字节）"))?;
            Ok(Some(key))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("读取旧主密钥失败: {e}")),
    }
}

/// 删除旧版主密钥条目（迁移完成后调用）。
pub fn delete_legacy_master_key() -> Result<(), String> {
    let entry = keyring::Entry::new(service_name(), LEGACY_MASTER_ACCOUNT)
        .map_err(|e| format!("无法访问系统凭据库: {e}"))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("清理旧主密钥失败: {e}")),
    }
}

#[cfg(test)]
pub struct MemoryCredentialStore(
    std::sync::Mutex<std::collections::HashMap<(CredentialKind, String), String>>,
);

#[cfg(test)]
impl Default for MemoryCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self(std::sync::Mutex::new(std::collections::HashMap::new()))
    }
}

#[cfg(test)]
impl CredentialStore for MemoryCredentialStore {
    fn set(&self, kind: CredentialKind, connection_id: &str, secret: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .insert((kind, connection_id.to_string()), secret.to_string());
        Ok(())
    }

    fn get(&self, kind: CredentialKind, connection_id: &str) -> Result<Option<String>, String> {
        Ok(self
            .0
            .lock()
            .map_err(|e| e.to_string())?
            .get(&(kind, connection_id.to_string()))
            .cloned())
    }

    fn delete(&self, kind: CredentialKind, connection_id: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .remove(&(kind, connection_id.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实际访问系统凭据库（会被写入临时条目后删除）。
    #[test]
    #[ignore = "需要系统凭据库，手动运行 cargo test -- --ignored"]
    fn keyring_roundtrip() {
        let account = format!("anoterm-test-{}", uuid::Uuid::new_v4());
        let entry = keyring::Entry::new(SERVICE_DEV, &account).unwrap();
        entry.set_password("test-secret").unwrap();
        assert_eq!(entry.get_password().unwrap(), "test-secret");
        entry.delete_credential().unwrap();
    }

    #[test]
    #[ignore = "需要系统凭据库，手动运行 cargo test -- --ignored"]
    fn credential_store_roundtrip() {
        let store = KeyringCredentialStore::new();
        let id = format!("test-{}", uuid::Uuid::new_v4());
        store.set(CredentialKind::Password, &id, "pw").unwrap();
        store
            .set(CredentialKind::Passphrase, &id, "passphrase")
            .unwrap();
        assert_eq!(
            store.get(CredentialKind::Password, &id).unwrap(),
            Some("pw".to_string())
        );
        assert_eq!(
            store.get(CredentialKind::Passphrase, &id).unwrap(),
            Some("passphrase".to_string())
        );
        store.delete(CredentialKind::Password, &id).unwrap();
        store.delete(CredentialKind::Passphrase, &id).unwrap();
        assert_eq!(store.get(CredentialKind::Password, &id).unwrap(), None);
        assert_eq!(store.get(CredentialKind::Passphrase, &id).unwrap(), None);
    }
}
