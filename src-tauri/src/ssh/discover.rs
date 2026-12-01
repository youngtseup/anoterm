//! `.ssh` 私钥发现：扫描用户目录下的私钥文件（只读）。
//!
//! 仅返回文件路径与元数据，不向前端返回私钥内容；扫描由用户在前端显式触发。

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use super::detect_encrypted_by_header;

/// 私钥文件大小上限（超过视为异常文件，不读取）。
const MAX_KEY_BYTES: u64 = 1024 * 1024;
/// 头部识别读取长度。
const HEADER_BYTES: u64 = 4096;

/// 可用的私钥候选项（不含密钥内容）。
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyCandidate {
    pub path: String,
    pub file_name: String,
    pub key_type: Option<String>,
    pub encrypted: Option<bool>,
    pub permission_warning: Option<String>,
}

/// 扫描 `~/.ssh` 下的私钥文件。
#[tauri::command]
pub fn ssh_discover_keys(app: AppHandle) -> Result<Vec<SshKeyCandidate>, String> {
    discover_keys(&ssh_dir(&app)?)
}

fn ssh_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .home_dir()
        .map(|home| home.join(".ssh"))
        .map_err(|e| format!("无法获取用户主目录: {e}"))
}

/// 扫描私钥候选；目录不存在时返回空列表。
pub fn discover_keys(ssh_dir: &Path) -> Result<Vec<SshKeyCandidate>, String> {
    if !ssh_dir.is_dir() {
        return Ok(Vec::new());
    }

    let rd = std::fs::read_dir(ssh_dir).map_err(|e| format!("读取 ~/.ssh 失败: {e}"))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_excluded_name(&name) {
            continue;
        }
        let Ok(md) = std::fs::metadata(&path) else {
            continue;
        };
        if !md.is_file() || md.len() > MAX_KEY_BYTES {
            continue;
        }
        let Ok(header) = read_header(&path) else {
            continue;
        };
        if !has_key_header(&header) {
            continue;
        }

        let header_encrypted = detect_encrypted_by_header(&header);
        let (key_type, encrypted) = match russh::keys::load_secret_key(&path, None) {
            Ok(key) => (Some(key.algorithm().as_str().to_string()), Some(false)),
            Err(russh::keys::Error::KeyIsEncrypted) => (None, Some(true)),
            // 头部像私钥但无法解析（可能是不支持的格式）：仍列出，连接时再报错
            Err(_) => (None, header_encrypted),
        };

        out.push(SshKeyCandidate {
            path: path.to_string_lossy().into_owned(),
            file_name: name,
            key_type,
            encrypted,
            permission_warning: permission_warning(&md),
        });
    }

    out.sort_by_key(|a| a.file_name.to_lowercase());
    Ok(out)
}

fn is_excluded_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".pub")
        || matches!(
            lower.as_str(),
            "config" | "known_hosts" | "known_hosts.old" | "authorized_keys" | "authorized_keys2"
        )
        || name.starts_with('.')
}

fn read_header(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.by_ref().take(HEADER_BYTES).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn has_key_header(content: &str) -> bool {
    let text = content.trim_start_matches('\u{feff}').trim_start();
    text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----")
        || text.starts_with("-----BEGIN RSA PRIVATE KEY-----")
        || text.starts_with("-----BEGIN EC PRIVATE KEY-----")
        || text.starts_with("-----BEGIN DSA PRIVATE KEY-----")
        || text.starts_with("-----BEGIN PRIVATE KEY-----")
        || text.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || text.starts_with("PuTTY-User-Key-File-")
}

#[cfg(unix)]
fn permission_warning(md: &std::fs::Metadata) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = md.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        Some(format!("私钥权限过宽（{mode:o}），建议 chmod 600"))
    } else {
        None
    }
}

#[cfg(not(unix))]
fn permission_warning(_md: &std::fs::Metadata) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_home_with_ssh() -> (PathBuf, PathBuf) {
        let home = std::env::temp_dir().join(format!("anoterm-ssh-test-{}", Uuid::new_v4()));
        let ssh_dir = home.join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        (home, ssh_dir)
    }

    #[test]
    fn discovers_key_candidates_and_skips_non_keys() {
        let (home, ssh_dir) = temp_home_with_ssh();
        std::fs::write(
            ssh_dir.join("id_ed25519"),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
        )
        .unwrap();
        std::fs::write(
            ssh_dir.join("id_rsa"),
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nAAAA\n-----END RSA PRIVATE KEY-----\n",
        )
        .unwrap();
        std::fs::write(ssh_dir.join("id_ed25519.pub"), "ssh-ed25519 AAAA").unwrap();
        std::fs::write(ssh_dir.join("known_hosts"), "example.com ssh-ed25519 AAAA").unwrap();
        std::fs::write(ssh_dir.join("random.txt"), "hello").unwrap();
        std::fs::create_dir_all(ssh_dir.join("subdir")).unwrap();

        let keys = discover_keys(&ssh_dir).unwrap();
        let names: Vec<_> = keys.iter().map(|key| key.file_name.as_str()).collect();
        assert_eq!(names, vec!["id_ed25519", "id_rsa"]);
        assert_eq!(keys[0].encrypted, None);
        assert_eq!(keys[1].encrypted, Some(true));

        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn missing_ssh_dir_returns_empty() {
        let dir = std::env::temp_dir().join(format!("anoterm-missing-{}", Uuid::new_v4()));
        assert!(discover_keys(&dir).unwrap().is_empty());
    }

    /// 使用当前用户真实 ~/.ssh 做冒烟检查（手动运行）。
    #[test]
    #[ignore = "读取真实 ~/.ssh，手动运行 cargo test -- --ignored"]
    fn discover_real_ssh_smoke() {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap();
        let ssh_dir = Path::new(&home).join(".ssh");
        let keys = discover_keys(&ssh_dir).unwrap();
        println!("keys: {keys:#?}");
    }
}
