const COMMANDS: &[&str] = &["secure_set", "secure_get", "secure_delete"];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .ios_path("ios")
        .build();
}
