use std::env;

fn main() {
    println!("cargo::rerun-if-changed=native/macos_workgroup.c");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        cc::Build::new()
            .file("native/macos_workgroup.c")
            .opt_level(3)
            .compile("mashedup_macos_rt");

        println!("cargo::rustc-link-lib=framework=CoreAudio");
        println!("cargo::rustc-link-lib=framework=AudioToolbox");
        println!("cargo::rustc-link-lib=framework=CoreFoundation");
        println!("cargo::rustc-link-lib=framework=Accelerate");
    }
}
