#[cfg(feature = "qt-menu")]
#[path = "qt-menu/shared.rs"]
mod shared;

fn main() {
    println!("cargo:rerun-if-env-changed=MYWM_PROFILE");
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
        let stream = shared::shared(
            "mywm_stream",
            &["src/stream.c", "src/audio_observer.c"],
            &pw,
            false,
        );
        println!("cargo:rustc-link-lib=dylib=mywm_stream");
        let menu = std::env::var("DEP_MYWM_MENU_LIBDIR").expect("Qt bridge directory");
        // Prefer this build's libraries over any previously staged copies.
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/{menu}:$ORIGIN/{stream}:$ORIGIN");
    }
    #[cfg(not(feature = "qt-menu"))]
    cc::Build::new()
        .file("src/stream.c")
        .file("src/audio_observer.c")
        .includes(pw.include_paths)
        .flag("-std=gnu11")
        .compile("my_wm_stream");
}
