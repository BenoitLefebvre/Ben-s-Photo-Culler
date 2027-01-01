use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=shim");
    let (includes, folders) = libraw();
    let mut shim = cc::Build::new();
    shim.cpp(true)
        .std("c++17")
        .file("shim/libraw_shim.cpp")
        .includes(&includes);
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        // LibRaw's header brings in Windows' own, which would replace std::min.
        shim.flag("/EHsc").define("NOMINMAX", None);
    }
    shim.compile("libraw_shim");
    for path in &folders {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    // The thread-safe build of LibRaw.
    println!("cargo:rustc-link-lib=raw_r");
}

/// The folders with LibRaw's headers and libraries.
fn libraw() -> (Vec<PathBuf>, Vec<PathBuf>) {
    /// Where packaging/native.sh has put the libraries.
    const FOLDER: &str = "CULLER_NATIVE";
    println!("cargo:rerun-if-env-changed={FOLDER}");
    if let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) {
        return (
            vec![folder.join("include/libraw")],
            vec![folder.join("lib")],
        );
    }
    // LibRaw's pkg-config file asks for libstdc++, which macOS does not have,
    // so only the paths are taken from it. `cc` links the right C++ library.
    let libraw = pkg_config::Config::new()
        .atleast_version("0.22")
        .cargo_metadata(false)
        .probe("libraw_r")
        .expect("LibRaw 0.22 or later is required: see README.md");
    (libraw.include_paths, libraw.link_paths)
}
