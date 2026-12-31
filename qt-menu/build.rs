fn main() {
    println!("cargo:rerun-if-changed=paint.cpp");
    let qt = pkg_config::probe_library("Qt6Gui").expect("Qt 6 Gui development files");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .pic(true)
        .includes(qt.include_paths)
        .file("paint.cpp")
        .compile("menu_paint");
}
