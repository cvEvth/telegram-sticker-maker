//! AI 密钥的保存位置。正式运行用系统凭据库，测试用内存实现。

use std::sync::Mutex;

use csm_core::tr;

/// 保存单个密钥；`set("")` 表示删除
pub trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, key: &str) -> Result<(), String>;
}

/// 系统凭据库（Windows 凭据管理器 / macOS 钥匙串 / Secret Service）
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringStore;

/// 凭据库里某个服务名下的密钥
struct Service(&'static str);

impl Service {
    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(self.0, "ai_api_key").map_err(|e| tr!("无法访问系统凭据库: {error}", error = e))
    }
}

const CURRENT: Service = Service(crate::paths::APP_NAME);
/// 0.4 及以前用的名字
const OLD: Service = Service("TelegramStickerMaker");

impl SecretStore for Service {
    fn get(&self) -> Result<Option<String>, String> {
        match self.entry()?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(tr!("无法访问系统凭据库: {error}", error = e)),
        }
    }

    fn set(&self, key: &str) -> Result<(), String> {
        let entry = self.entry()?;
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

impl SecretStore for KeyringStore {
    fn get(&self) -> Result<Option<String>, String> {
        get_or_move(&CURRENT, &OLD)
    }

    fn set(&self, key: &str) -> Result<(), String> {
        CURRENT.set(key)?;
        // 旧的不删，清空密钥后下次启动又会被搬回来
        OLD.set("")
    }
}

/// 新名字下没有密钥时，把旧名字下的搬过来；确认写好了才删旧的
fn get_or_move(current: &dyn SecretStore, old: &dyn SecretStore) -> Result<Option<String>, String> {
    if let Some(key) = current.get()? {
        return Ok(Some(key));
    }
    let key = match old.get() {
        Ok(Some(key)) => key,
        Ok(None) => return Ok(None),
        Err(e) => {
            log::warn!("旧版保存的密钥读不出来: {e}");
            return Ok(None);
        }
    };
    let moved = current.set(&key).and_then(|()| current.get());
    if moved.is_ok_and(|now| now.as_deref() == Some(&key))
        && let Err(e) = old.set("")
    {
        log::warn!("旧版保存的密钥没能删除: {e}");
    }
    Ok(Some(key))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_moves_to_the_new_name() {
        let (current, old) = (MemoryStore::default(), MemoryStore::default());
        assert_eq!(get_or_move(&current, &old), Ok(None));
        old.set("k1").unwrap();
        assert_eq!(get_or_move(&current, &old), Ok(Some("k1".into())));
        assert_eq!((current.get(), old.get()), (Ok(Some("k1".into())), Ok(None)));
        old.set("k2").unwrap();
        assert_eq!(get_or_move(&current, &old), Ok(Some("k1".into())));
        assert_eq!(get_or_move(&MemoryStore::default(), &MemoryStore::unavailable()), Ok(None));
    }
}
