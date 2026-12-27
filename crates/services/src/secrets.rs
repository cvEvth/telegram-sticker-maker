//! AI 密钥的保存位置。正式运行用系统凭据库，测试用内存实现。

use std::sync::Mutex;

use tsm_core::tr;

/// 保存单个密钥；`set("")` 表示删除
pub trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, key: &str) -> Result<(), String>;
}

/// 系统凭据库（Windows 凭据管理器 / macOS 钥匙串 / Secret Service）
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringStore;

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(crate::paths::APP_NAME, "ai_api_key").map_err(|e| tr!("无法访问系统凭据库: {error}", error = e))
}

impl SecretStore for KeyringStore {
    fn get(&self) -> Result<Option<String>, String> {
        match entry()?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(tr!("无法访问系统凭据库: {error}", error = e)),
        }
    }

    fn set(&self, key: &str) -> Result<(), String> {
        let entry = entry()?;
        let result = if key.is_empty() {
            match entry.delete_credential() {
                Err(keyring::Error::NoEntry) => Ok(()),
                other => other,
            }
        } else {
            entry.set_password(key)
        };
        result.map_err(|e| tr!("无法访问系统凭据库: {error}", error = e))
    }
}

/// 只存在内存里（测试用）
#[derive(Debug, Default)]
pub struct MemoryStore {
    value: Mutex<Option<String>>,
    /// 模拟凭据库不可用
    broken: bool,
}

impl MemoryStore {
    /// 读写都失败的凭据库
    pub fn unavailable() -> Self {
        Self { broken: true, ..Default::default() }
    }
}

impl SecretStore for MemoryStore {
    fn get(&self) -> Result<Option<String>, String> {
        if self.broken {
            return Err("broken".into());
        }
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, key: &str) -> Result<(), String> {
        if self.broken {
            return Err("broken".into());
        }
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = (!key.is_empty()).then(|| key.to_owned());
        Ok(())
    }
}
