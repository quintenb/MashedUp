use std::env;

fn main() {
    println!("cargo::rerun-if-changed=native/macos_workgroup.c");
    println!("cargo::rerun-if-changed=native/macos_au_host.m");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        cc::Build::new()
            .file("native/macos_workgroup.c")
            .opt_level(3)
            .compile("mashedup_macos_rt");

        cc::Build::new()
            .file("native/macos_au_host.m")
            .flag("-fobjc-arc")
            .flag("-Wno-deprecated-declarations")
            .opt_level(3)
            .compile("mashedup_macos_au_host");

        println!("cargo::rustc-link-lib=framework=CoreAudio");
        println!("cargo::rustc-link-lib=framework=AudioToolbox");
        println!("cargo::rustc-link-lib=framework=AVFAudio");
        println!("cargo::rustc-link-lib=framework=CoreAudioKit");
        println!("cargo::rustc-link-lib=framework=AppKit");
        println!("cargo::rustc-link-lib=framework=Foundation");
        println!("cargo::rustc-link-lib=framework=CoreFoundation");
        println!("cargo::rustc-link-lib=framework=Accelerate");
        println!("cargo::rustc-link-lib=framework=Security");
    }
}
