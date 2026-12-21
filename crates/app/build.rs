//! Embeds the app icon in the Windows executable (resource 1, which gpui
//! loads for its windows). Other systems take the icon from packaging:
//! the `.desktop` file and hicolor icons on Linux, the `.icns` in the app
//! bundle on macOS (see `packaging/`).

fn main() {
    let rc = "assets/icons/windows/rustnotes.rc";
    println!("cargo:rerun-if-changed={rc}");
    println!("cargo:rerun-if-changed=assets/icons/windows/rustnotes.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    match embed_resource::compile(rc, embed_resource::NONE) {
        embed_resource::CompilationResult::NotAttempted(why) => {
            println!("cargo:warning=app icon not embedded (no resource compiler): {why}")
        }
        other => other
            .manifest_optional()
            .expect("app icon resource compiles"),
    }
}
