// Linux native libraries for the optional Qt build.
pub fn shared(name: &str, files: &[&str], config: &pkg_config::Library, cpp: bool) {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let soname = format!("lib{name}.so");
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
        .arg(out.join(&soname));
    for path in &config.link_paths {
        link.arg("-L").arg(path);
    }
    for lib in &config.libs {
        link.arg(format!("-l{lib}"));
    }
    assert!(link.status().expect("run native linker").success(), "failed to link {soname}");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib={name}");
}
