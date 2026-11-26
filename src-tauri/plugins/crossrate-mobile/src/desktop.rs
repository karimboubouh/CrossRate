use serde::de::DeserializeOwned;
use tauri::{plugin::PluginApi, AppHandle, Runtime};

use crate::models::*;

pub fn init<R: Runtime, C: DeserializeOwned>(
    app: &AppHandle<R>,
    _api: PluginApi<R, C>,
) -> crate::Result<CrossrateMobile<R>> {
    Ok(CrossrateMobile(app.clone()))
}

/// Desktop builds do not use remote server credentials; the desktop app keeps
/// its settings on disk and talks to Tauri IPC directly.
pub struct CrossrateMobile<R: Runtime>(AppHandle<R>);

impl<R: Runtime> CrossrateMobile<R> {
    pub fn secure_set(&self, _payload: CredentialSetRequest) -> crate::Result<()> {
        Err(crate::Error::Message(
            "secure credential storage is only available on mobile".into(),
        ))
    }

    pub fn secure_get(&self, _payload: CredentialKeyRequest) -> crate::Result<CredentialValue> {
        Err(crate::Error::Message(
            "secure credential storage is only available on mobile".into(),
        ))
    }

    pub fn secure_delete(&self, _payload: CredentialKeyRequest) -> crate::Result<()> {
        Err(crate::Error::Message(
            "secure credential storage is only available on mobile".into(),
        ))
    }

    pub fn push_register(&self) -> crate::Result<PushStatus> {
        Ok(PushStatus {
            permission: "unsupported".to_string(),
            ..PushStatus::default()
        })
    }

    pub fn push_status(&self) -> crate::Result<PushStatus> {
        Ok(PushStatus {
            permission: "unsupported".to_string(),
            ..PushStatus::default()
        })
    }
}
