// Linux native libraries for the optional Qt build.
pub fn shared(name: &str, files: &[&str], config: &pkg_config::Library, cpp: bool) -> String {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let soname = format!("lib{name}.so");
    let tmp = out.join(format!("{soname}.tmp"));
    let mut link = cc::Build::new()
        .cpp(cpp)
        .std(if cpp { "c++17" } else { "gnu11" })
        .pic(true)
        .includes(&config.include_paths)
        .get_compiler()
        .to_command();
    link.args(["-shared", "-Wl,-z,defs", "-Wl,-z,relro,-z,now"])
        .arg(format!("-Wl,-soname,{soname}"))
        .args(files)
        .arg("-o")
        .arg(&tmp);
    for path in &config.link_paths {
        link.arg("-L").arg(path);
    }
    for lib in &config.libs {
        link.arg(format!("-l{lib}"));
    }
    assert!(
        link.status().expect("run native linker").success(),
        "failed to link {soname}"
    );
    // Never truncate a library mapped by a running compositor.
    std::fs::rename(tmp, out.join(&soname)).expect("publish native library");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib={name}");

    // Cargo uses both build/crate-hash/out and build/crate/hash/out.
    let build = out
        .ancestors()
        .find(|p| p.ends_with("build"))
        .expect("Cargo build directory");
    out.strip_prefix(build.parent().unwrap())
        .unwrap()
        .display()
        .to_string()
}
