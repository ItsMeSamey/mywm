fn main() {
    println!("cargo:rerun-if-changed=src/stream.c");
    println!("cargo:rerun-if-changed=src/audio_observer.c");
    println!("cargo:rerun-if-changed=src/audio_observer_state.h");
    let pw = pkg_config::Config::new()
        .atleast_version("0.3.73")
        .probe("libpipewire-0.3")
        .expect("PipeWire development headers");
    cc::Build::new()
        .file("src/stream.c")
        .file("src/audio_observer.c")
        .includes(pw.include_paths)
        .flag("-std=gnu11")
        .compile("my_wm_stream");
}
