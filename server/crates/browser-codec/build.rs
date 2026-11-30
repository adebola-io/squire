fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!("cargo:rerun-if-changed=native/macos_stream.m");
        cc::Build::new()
            .file("native/macos_stream.m")
            .opt_level(3)
            .flag("-fobjc-arc")
            .flag("-Wno-deprecated-declarations")
            .compile("squire_macos_stream");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
    }
}
