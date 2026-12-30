//! Put the icon, the name and the version into the Windows program.
fn main() {
    println!("cargo:rerun-if-changed=assets/brand/lith.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let result = winresource::WindowsResource::new()
        .set_icon("assets/brand/lith.ico")
        .set("ProductName", "Lith")
        .set("FileDescription", "Lith")
        .compile();
    match result {
        Ok(()) => {}
        // Checking the Windows code on Linux needs no resource compiler.
        Err(error) if !cfg!(windows) => println!("cargo:warning=no icon was embedded: {error}"),
        Err(error) => panic!("could not embed the icon: {error}"),
    }
}
