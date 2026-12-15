fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&["start_preview", "submit_preview", "poll_preview", "stop_preview"]),
        ),
    )
    .expect("build desktop preview");
}
