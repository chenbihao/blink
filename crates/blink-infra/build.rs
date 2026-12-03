fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // blink-infra 依赖 tauri/wry，单测二进制会链接 comctl32 v6 独有的 TaskDialogIndirect；
    // rustc-link-arg 仅作用于本 crate 自身的可执行产物（lib 单测/examples），不透传给下游 bin。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
