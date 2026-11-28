use std::env;
use std::path::Path;

fn main() {
    let src_path = Path::new("src");

    println!("cargo::rerun-if-changed=src/wrapper.h");
    println!("cargo::rerun-if-changed=src/wrapper.cpp");
    println!("cargo::rerun-if-changed=signalsmith-stretch/signalsmith-stretch.h");

    let mut build = cc::Build::new();
    build
        .file(src_path.join("wrapper.cpp"))
        .include(Path::new("signalsmith-stretch"))
        .include(Path::new("."))
        .cpp(true)
        .std("c++14")
        .opt_level(3);

    // Unlock Apple Accelerate (vDSP / AMX / NEON hardware FFTs & vector math) on macOS!
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" || target_os == "ios" {
        build
            .define("SIGNALSMITH_USE_ACCELERATE", None)
            .define("ACCELERATE_NEW_LAPACK", None);
        println!("cargo::rustc-link-lib=framework=Accelerate");
    }

    build.compile("signalsmith-stretch");

    let bindings = bindgen::Builder::default()
        .header(src_path.join("wrapper.h").as_os_str().to_str().unwrap())
        .allowlist_item("signalsmith_stretch_.*")
        .generate()
        .expect("Unable to generate bindings");

    let out_path = Path::new(&env::var("OUT_DIR").unwrap()).join("bindings.rs");
    bindings
        .write_to_file(out_path)
        .expect("Couldn't write bindings!");
}
