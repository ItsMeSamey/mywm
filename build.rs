fn main() {
    println!("cargo:rerun-if-changed=src/stream.c");
    let pw = pkg_config::Config::new()
        .atleast_version("0.3.73")
        .probe("libpipewire-0.3")
        .expect("PipeWire development headers");
    cc::Build::new()
        .file("src/stream.c")
        .includes(pw.include_paths)
        .flag("-std=gnu11")
        .compile("my_wm_stream");
}
