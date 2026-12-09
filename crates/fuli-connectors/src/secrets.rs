//! Source secrets live in the OS credential store (macOS Keychain, Windows Credential
//! Manager, Linux Secret Service) under service `fuli`, account `source:<source_id>`.
//! They never touch SQLite, logs, exports or MCP payloads.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::connector::{ConnectorError, ConnectorResult};

pub const KEYRING_SERVICE: &str = "fuli";

pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> ConnectorResult<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> ConnectorResult<()>;
    fn delete(&self, account: &str) -> ConnectorResult<()>;
}

#[derive(Debug, Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    fn entry(account: &str) -> ConnectorResult<keyring::Entry> {
        keyring::Entry::new(KEYRING_SERVICE, account)
            .map_err(|e| ConnectorError::Other(format!("无法打开系统钥匙串：{e}")))
    }
}

impl SecretStore for KeyringSecrets {
    fn get(&self, account: &str) -> ConnectorResult<Option<String>> {
        match Self::entry(account)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(ConnectorError::Other(format!("读取系统钥匙串失败：{e}"))),
        }
    }

    fn set(&self, account: &str, secret: &str) -> ConnectorResult<()> {
        Self::entry(account)?
            .set_password(secret)
            .map_err(|e| ConnectorError::Other(format!("写入系统钥匙串失败：{e}")))
    }

    fn delete(&self, account: &str) -> ConnectorResult<()> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(ConnectorError::Other(format!("删除钥匙串条目失败：{e}"))),
        }
    }
}

/// In-memory store for tests and headless runs.
#[derive(Debug, Default)]
pub struct MemorySecrets {
    inner: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: &str) -> ConnectorResult<Option<String>> {
        Ok(self
            .inner
            .lock()
            .expect("secrets lock")
            .get(account)
            .cloned())
    }

    fn set(&self, account: &str, secret: &str) -> ConnectorResult<()> {
        self.inner
            .lock()
            .expect("secrets lock")
            .insert(account.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, account: &str) -> ConnectorResult<()> {
        self.inner.lock().expect("secrets lock").remove(account);
        Ok(())
    }
}
