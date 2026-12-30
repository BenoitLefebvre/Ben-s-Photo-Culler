fn main() {
    println!("cargo:rerun-if-changed=shim");
    // LibRaw's pkg-config file asks for libstdc++, which macOS does not have,
    // so only the paths are taken from it. `cc` links the right C++ library.
    let libraw = pkg_config::Config::new()
        .atleast_version("0.22")
        .cargo_metadata(false)
        .probe("libraw_r")
        .expect("LibRaw 0.22 or later is required: brew install libraw");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .file("shim/libraw_shim.cpp")
        .includes(&libraw.include_paths)
        .compile("libraw_shim");
    for path in &libraw.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    // The thread-safe build of LibRaw.
    println!("cargo:rustc-link-lib=raw_r");
}
