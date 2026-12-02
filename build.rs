//! 把 assets/logo/videocompare.ico 编译成 Windows 资源并链接进 exe。
//! 这样资源管理器/任务栏才会显示产品图标 —— .with_icon() 只管运行时窗口图标，
//! 管不到 exe 文件本身的图标。
fn main() {
    println!("cargo:rerun-if-changed=assets/logo/videocompare.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    // .rc 里路径必须用正斜杠：rc.exe/windres 会把 \a \v \R 等当转义序列。
    // manifest 本身在 CI 上是 D:\a\...，必须整体替换反斜杠，不能只拼尾巴。
    let ico = format!("{manifest}/assets/logo/videocompare.ico").replace('\\', "/");
    let rc_path = format!("{out}/videocompare_icon.rc").replace('/', "\\");
    let res_path = format!("{out}/videocompare_icon.res").replace('/', "\\");

    let rc_body = format!("1 ICON \"{ico}\"\n");
    std::fs::write(&rc_path, rc_body).expect("写 .rc 失败");

    // CI 用 MSVC（rc.exe），本地 MinGW 用 windres，两者都试，成功即可。
    let msvc = std::process::Command::new("rc")
        .args(["/nologo", "/fo", &res_path, &rc_path])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !msvc {
        let gnu = std::process::Command::new("windres")
            .args(["-O", "coff", "-i", &rc_path, "-o", &res_path])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !gnu {
            panic!("图标资源编译失败：rc.exe（MSVC）和 windres（MinGW）都不可用");
        }
    }

    println!("cargo:rustc-link-arg={res_path}");
}
