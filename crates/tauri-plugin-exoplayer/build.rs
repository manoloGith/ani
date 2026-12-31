const COMMANDS: &[&str] = &["play", "installApk"];

fn main() {
    tauri_plugin::Builder::new(COMMANDS).android_path("android").build();
}
