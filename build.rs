#[cfg(feature = "qt-menu")]
#[path = "qt-menu/shared.rs"]
mod shared;

fn main() {
    if std::env::var_os("CARGO_FEATURE_QT_MENU").is_some() {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    }
    println!("cargo:rerun-if-changed=src/stream.c");
    println!("cargo:rerun-if-changed=src/audio_observer.c");
    println!("cargo:rerun-if-changed=src/audio_observer_state.h");
    let pw = pkg_config::Config::new()
        .atleast_version("0.3.73")
        .probe("libpipewire-0.3")
        .expect("PipeWire development headers");
    #[cfg(feature = "qt-menu")]
    {
        println!("cargo:rerun-if-changed=qt-menu/shared.rs");
        shared::shared("mywm_stream", &["src/stream.c", "src/audio_observer.c"], &pw, false);
    }
    #[cfg(not(feature = "qt-menu"))]
    cc::Build::new()
        .file("src/stream.c")
        .file("src/audio_observer.c")
        .includes(pw.include_paths)
        .flag("-std=gnu11")
        .compile("my_wm_stream");
}
