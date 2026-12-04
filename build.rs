// Nhúng app.manifest vào .exe bằng linker MSVC, không cần crate phụ.
// Manifest khai báo Windows 8+ (bắt buộc để cửa sổ CON dùng được WS_EX_LAYERED
// trên Windows 11 24H2) và DPI Per-Monitor V2 (để phủ đúng 1920x1080 khi scale 125%).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");

    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("windows-msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
    } else if target.contains("windows") {
        println!("cargo:warning=Manifest chỉ được nhúng với toolchain MSVC.");
    }
}
