use tauri::{command, AppHandle, Runtime};

use crate::models::*;
use crate::CrossrateMobileExt;
use crate::Result;

#[command]
pub(crate) async fn secure_set<R: Runtime>(
    app: AppHandle<R>,
    payload: CredentialSetRequest,
) -> Result<()> {
    app.crossrate_mobile().secure_set(payload)
}

#[command]
pub(crate) async fn secure_get<R: Runtime>(
    app: AppHandle<R>,
    payload: CredentialKeyRequest,
) -> Result<CredentialValue> {
    app.crossrate_mobile().secure_get(payload)
}

#[command]
pub(crate) async fn secure_delete<R: Runtime>(
    app: AppHandle<R>,
    payload: CredentialKeyRequest,
) -> Result<()> {
    app.crossrate_mobile().secure_delete(payload)
}

#[command]
pub(crate) async fn push_register<R: Runtime>(app: AppHandle<R>) -> Result<PushStatus> {
    app.crossrate_mobile().push_register()
}

#[command]
pub(crate) async fn push_status<R: Runtime>(app: AppHandle<R>) -> Result<PushStatus> {
    app.crossrate_mobile().push_status()
}
