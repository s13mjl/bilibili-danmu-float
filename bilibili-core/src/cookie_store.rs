//! 登录 cookie 的本地持久化。
//!
//! 登录成功后把 cookie 用 Windows DPAPI（CurrentUser 作用域）加密存下来，
//! 下次启动直接复用，不必再开浏览器扫码。
//! 文件放在 `%LOCALAPPDATA%\bilibili-danmu\cookie.bin`。
//! 旧版本的明文 `cookie.txt` 在首次读取时会自动迁移成加密文件并删除。

use crate::log::data_dir;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// 加密后的 cookie 文件名。
const FILE_NAME: &str = "cookie.bin";
/// 旧版明文 cookie 文件名。
const LEGACY_FILE_NAME: &str = "cookie.txt";

/// 加密 cookie 文件路径。
pub fn cookie_path() -> PathBuf {
    data_dir().join(FILE_NAME)
}

/// 旧版明文 cookie 文件路径。
pub fn legacy_cookie_path() -> PathBuf {
    data_dir().join(LEGACY_FILE_NAME)
}

/// 保存 cookie（DPAPI 加密后落盘）。
pub fn save_cookie(cookie: &str) -> Result<(), String> {
    let path = cookie_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    let encrypted = protect(cookie.as_bytes())?;
    std::fs::write(&path, encrypted).map_err(|e| format!("写入 cookie 失败: {}", e))
}

/// 读取已保存的 cookie；没有或内容为空时返回 `None`。
///
/// 如果只存在旧版明文 `cookie.txt`，会读出来自动迁移成加密文件并删除明文。
pub fn load_cookie() -> Option<String> {
    let path = cookie_path();
    if let Ok(encrypted) = std::fs::read(&path) {
        let plain = unprotect(&encrypted).ok()?;
        let cookie = String::from_utf8(plain).ok()?.trim().to_string();
        return if cookie.is_empty() {
            None
        } else {
            Some(cookie)
        };
    }

    // 旧版明文迁移
    let legacy = legacy_cookie_path();
    let content = std::fs::read_to_string(&legacy).ok()?;
    let cookie = content.trim().to_string();
    if cookie.is_empty() {
        let _ = std::fs::remove_file(&legacy);
        return None;
    }
    if save_cookie(&cookie).is_ok() {
        let _ = std::fs::remove_file(&legacy);
    }
    Some(cookie)
}

/// 删除已保存的 cookie（加密文件与旧版明文文件都清掉）。
pub fn clear_cookie() {
    let _ = std::fs::remove_file(cookie_path());
    let _ = std::fs::remove_file(legacy_cookie_path());
}

/// cookie 是否还有效（至少要有 SESSDATA 与 DedeUserID，且 SESSDATA 未过期）。
pub fn is_usable(cookie: &str) -> bool {
    cookie.contains("SESSDATA") && cookie.contains("DedeUserID") && !is_expired(cookie)
}

/// SESSDATA 是否已过期（能解析出过期时间且已过期）。
pub fn is_expired(cookie: &str) -> bool {
    match sessdata_expiry(cookie) {
        Some(expire_at) => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            expire_at <= now
        }
        None => false,
    }
}

/// 从 cookie 里解析 SESSDATA 的过期时间戳（Unix 秒）。
///
/// SESSDATA 的值 URL 解码后形如 `<session>,<expire_ts>,<extra>`。
pub fn sessdata_expiry(cookie: &str) -> Option<u64> {
    let start = cookie.find("SESSDATA=")? + "SESSDATA=".len();
    let rest = &cookie[start..];
    let value = rest.split(';').next().unwrap_or(rest);
    let decoded = value.replace("%2C", ",").replace("%2c", ",");
    let mut parts = decoded.split(',');
    parts.next()?;
    parts.next()?.trim().parse::<u64>().ok()
}

/// 用 DPAPI 加密（CurrentUser 作用域，只有当前用户能解密）。
fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            windows::core::PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI 加密失败: {}", e))?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(bytes)
    }
}

/// 用 DPAPI 解密。
fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI 解密失败: {}", e))?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usability_check() {
        assert!(is_usable("SESSDATA=abc%2Cdef; DedeUserID=12345"));
        assert!(!is_usable("SESSDATA=abc"));
        assert!(!is_usable("DedeUserID=12345"));
        assert!(!is_usable(""));
    }

    #[test]
    fn expired_sessdata_is_not_usable() {
        // 2020-01-01 左右的过期时间，必然已过期
        let expired = "SESSDATA=abc%2C1577836800%2Cxyz; DedeUserID=12345";
        assert_eq!(sessdata_expiry(expired), Some(1577836800));
        assert!(is_expired(expired));
        assert!(!is_usable(expired));

        // 2099 年过期
        let valid = "SESSDATA=abc%2C4070908800%2Cxyz; DedeUserID=12345";
        assert!(!is_expired(valid));
        assert!(is_usable(valid));
    }

    #[test]
    fn dpapi_round_trip_hides_plaintext() {
        let plain = b"SESSDATA=secret-value; DedeUserID=12345";
        let encrypted = protect(plain).expect("encrypt");
        assert_ne!(encrypted, plain);
        assert!(!String::from_utf8_lossy(&encrypted).contains("SESSDATA"));
        let decrypted = unprotect(&encrypted).expect("decrypt");
        assert_eq!(decrypted, plain);
    }

    #[test]
    fn cookie_path_is_under_app_data_dir() {
        let path = cookie_path();
        assert_eq!(path.file_name().unwrap(), "cookie.bin");
        assert!(path.parent().unwrap().ends_with("bilibili-danmu"));
    }
}
