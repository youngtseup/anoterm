//! 旧版凭据解密（仅供启动迁移使用）。
//!
//! v1 使用内置固定密钥；v2 使用旧版系统凭据库中的主密钥。新版本所有
//! 连接密码与私钥口令均直接保存在系统凭据库，不再写入数据库密文。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;

/// 旧版 v1 加密值前缀。
const PREFIX_V1: &str = "enc:v1:";
/// 旧版 v2 加密值前缀。
const PREFIX_V2: &str = "enc:v2:";

/// 旧版内置固定主密钥（32 字节），仅用于解密历史数据。
const LEGACY_MASTER_KEY_V1: [u8; 32] = [
    0x5f, 0x1a, 0x8c, 0x3e, 0x9d, 0x2b, 0x47, 0xf0, 0x6c, 0x81, 0x04, 0xab, 0x7d, 0x33, 0xe9, 0x52,
    0x0d, 0x96, 0xb4, 0x2e, 0x71, 0xc8, 0x5a, 0x13, 0x88, 0x42, 0xdf, 0x60, 0x35, 0xa7, 0x19, 0x6b,
];

/// 解密旧版 v1 数据。
pub fn decrypt_legacy_v1(stored: &str) -> Result<String, String> {
    let b64 = stored
        .strip_prefix(PREFIX_V1)
        .ok_or_else(|| "不是旧版 v1 加密数据".to_string())?;
    decrypt_payload(&LEGACY_MASTER_KEY_V1, b64)
}

/// 解密旧版 v2 数据（需要旧主密钥）。
pub fn decrypt_legacy_v2(stored: &str, key: &[u8; 32]) -> Result<String, String> {
    let b64 = stored
        .strip_prefix(PREFIX_V2)
        .ok_or_else(|| "不是旧版 v2 加密数据".to_string())?;
    decrypt_payload(key, b64)
}

/// 判断是否为旧版 v1 加密格式。
pub fn is_encrypted_v1(stored: &str) -> bool {
    stored.starts_with(PREFIX_V1)
}

/// 判断是否为旧版 v2 加密格式。
pub fn is_encrypted_v2(stored: &str) -> bool {
    stored.starts_with(PREFIX_V2)
}

fn decrypt_payload(key: &[u8], b64: &str) -> Result<String, String> {
    let payload = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("凭据数据解码失败: {e}"))?;
    if payload.len() < 12 + 16 {
        return Err("凭据数据长度非法".to_string());
    }
    let (iv, ct) = payload.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let plain = cipher
        .decrypt(Nonce::from_slice(iv), ct)
        .map_err(|_| "凭据解密失败（密钥不匹配或数据损坏）".to_string())?;
    String::from_utf8(plain).map_err(|e| format!("凭据解码失败: {e}"))
}

#[cfg(test)]
fn encrypt_payload(key: &[u8], plain: &str, iv: [u8; 12]) -> String {
    let cipher = Aes256Gcm::new_from_slice(key).unwrap();
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&iv), plain.as_bytes())
        .unwrap();
    let mut payload = Vec::with_capacity(iv.len() + ciphertext.len());
    payload.extend_from_slice(&iv);
    payload.extend_from_slice(&ciphertext);
    base64::engine::general_purpose::STANDARD.encode(payload)
}

/// 构造旧版 v1 密文（仅测试使用）。
#[cfg(test)]
pub(crate) fn encrypt_legacy_v1_for_test(plain: &str) -> String {
    format!(
        "{PREFIX_V1}{}",
        encrypt_payload(&LEGACY_MASTER_KEY_V1, plain, [3u8; 12])
    )
}

/// 构造旧版 v2 密文（仅测试使用）。
#[cfg(test)]
pub(crate) fn encrypt_legacy_v2_for_test(plain: &str, key: &[u8; 32]) -> String {
    format!("{PREFIX_V2}{}", encrypt_payload(key, plain, [4u8; 12]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_legacy_v1() {
        let stored = encrypt_legacy_v1_for_test("old-secret");
        assert!(is_encrypted_v1(&stored));
        assert_eq!(decrypt_legacy_v1(&stored).unwrap(), "old-secret");
    }

    #[test]
    fn decrypts_legacy_v2_with_key() {
        let key = [9u8; 32];
        let stored = encrypt_legacy_v2_for_test("v2-secret", &key);
        assert!(is_encrypted_v2(&stored));
        assert_eq!(decrypt_legacy_v2(&stored, &key).unwrap(), "v2-secret");
    }

    #[test]
    fn decrypt_with_wrong_key_fails() {
        let stored = encrypt_legacy_v2_for_test("secret", &[9u8; 32]);
        assert!(decrypt_legacy_v2(&stored, &[1u8; 32]).is_err());
    }

    #[test]
    fn decrypt_tampered_fails() {
        let mut stored = encrypt_legacy_v1_for_test("secret");
        stored.push('A');
        assert!(decrypt_legacy_v1(&stored).is_err());
    }

    #[test]
    fn rejects_plaintext_and_wrong_version() {
        assert!(decrypt_legacy_v1("legacy-plain").is_err());
        assert!(decrypt_legacy_v2("enc:v1:abcd", &[9u8; 32]).is_err());
        assert!(!is_encrypted_v1("legacy-plain"));
        assert!(!is_encrypted_v2("enc:v1:abcd"));
    }
}
