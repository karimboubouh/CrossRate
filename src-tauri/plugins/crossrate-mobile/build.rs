const COMMANDS: &[&str] = &[
    "secure_set",
    "secure_get",
    "secure_delete",
    "push_register",
    "push_status",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .ios_path("ios")
        .build();
}
