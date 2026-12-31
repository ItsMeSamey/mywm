mod shared;

fn main() {
    println!("cargo:rerun-if-changed=paint.cpp");
    println!("cargo:rerun-if-changed=shared.rs");
    let qt = pkg_config::Config::new()
        .statik(false)
        .cargo_metadata(false)
        .probe("Qt6Gui")
        .expect("Qt 6 Gui development files");
    let dir = shared::shared("mywm_menu", &["paint.cpp"], &qt, true);
    println!("cargo:libdir={dir}");
}
