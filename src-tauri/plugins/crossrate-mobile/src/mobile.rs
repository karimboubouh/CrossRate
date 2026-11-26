use serde::de::DeserializeOwned;
use tauri::{
    plugin::{PluginApi, PluginHandle},
    AppHandle, Runtime,
};

use crate::models::*;

#[cfg(target_os = "ios")]
tauri::ios_plugin_binding!(init_plugin_crossrate_mobile);

pub fn init<R: Runtime, C: DeserializeOwned>(
    _app: &AppHandle<R>,
    api: PluginApi<R, C>,
) -> crate::Result<CrossrateMobile<R>> {
    #[cfg(target_os = "android")]
    let handle =
        api.register_android_plugin("com.crossrate.mobile.plugin", "CrossrateMobilePlugin")?;
    #[cfg(target_os = "ios")]
    let handle = api.register_ios_plugin(init_plugin_crossrate_mobile)?;
    Ok(CrossrateMobile(handle))
}

/// Access to the crossrate-mobile native APIs.
pub struct CrossrateMobile<R: Runtime>(PluginHandle<R>);

impl<R: Runtime> CrossrateMobile<R> {
    /// Store a secret in iOS Keychain / Android Keystore-backed storage.
    pub fn secure_set(&self, payload: CredentialSetRequest) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<serde_json::Value>("secure_set", payload)
            .map(|_| ())
            .map_err(Into::into)
    }

    /// Read a secret. Returns `None` when absent.
    pub fn secure_get(&self, payload: CredentialKeyRequest) -> crate::Result<CredentialValue> {
        self.0
            .run_mobile_plugin("secure_get", payload)
            .map_err(Into::into)
    }

    /// Remove a secret.
    pub fn secure_delete(&self, payload: CredentialKeyRequest) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<serde_json::Value>("secure_delete", payload)
            .map(|_| ())
            .map_err(Into::into)
    }

    /// Ask the OS for notification permission and start token registration.
    /// Tokens arrive asynchronously; callers poll `push_status`.
    pub fn push_register(&self) -> crate::Result<PushStatus> {
        self.0
            .run_mobile_plugin("push_register", serde_json::json!({}))
            .map_err(Into::into)
    }

    /// Read permission, cached token and any notification tap that opened the
    /// app. Taps are consumed once.
    pub fn push_status(&self) -> crate::Result<PushStatus> {
        self.0
            .run_mobile_plugin("push_status", serde_json::json!({}))
            .map_err(Into::into)
    }
}
