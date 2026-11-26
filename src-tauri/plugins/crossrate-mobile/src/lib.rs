use tauri::{
    plugin::{Builder, TauriPlugin},
    Manager, Runtime,
};

pub use models::*;

#[cfg(desktop)]
mod desktop;
#[cfg(mobile)]
mod mobile;

mod commands;
mod error;
mod models;

pub use error::{Error, Result};

#[cfg(desktop)]
use desktop::CrossrateMobile;
#[cfg(mobile)]
use mobile::CrossrateMobile;

/// Extensions to [`tauri::App`], [`tauri::AppHandle`] and [`tauri::Window`] to
/// access the crossrate-mobile APIs.
pub trait CrossrateMobileExt<R: Runtime> {
    fn crossrate_mobile(&self) -> &CrossrateMobile<R>;
}

impl<R: Runtime, T: Manager<R>> crate::CrossrateMobileExt<R> for T {
    fn crossrate_mobile(&self) -> &CrossrateMobile<R> {
        self.state::<CrossrateMobile<R>>().inner()
    }
}

/// Initializes the plugin.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("crossrate-mobile")
        .invoke_handler(tauri::generate_handler![
            commands::secure_set,
            commands::secure_get,
            commands::secure_delete,
            commands::push_register,
            commands::push_status
        ])
        .setup(|app, api| {
            #[cfg(mobile)]
            let crossrate_mobile = mobile::init(app, api)?;
            #[cfg(desktop)]
            let crossrate_mobile = desktop::init(app, api)?;
            app.manage(crossrate_mobile);
            Ok(())
        })
        .build()
}
