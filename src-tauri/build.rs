fn main() {
    println!("cargo:rerun-if-env-changed=ANI_TRAKT_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=ANI_TRAKT_CLIENT_SECRET");
    tauri_build::build()
}
