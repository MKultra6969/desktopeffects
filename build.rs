fn main() {
    println!("cargo:rerun-if-changed=assets/desktopeffects.ico");
    println!("cargo:rerun-if-changed=assets/desktopeffects.exe.manifest");

    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/desktopeffects.ico");
            res.set_manifest_file("assets/desktopeffects.exe.manifest");
            res.set("ProductName", "DesktopEffects");
            res.set(
                "FileDescription",
                "DesktopEffects — GPU-accelerated desktop weather overlay",
            );
            res.set("OriginalFilename", "desktopeffects.exe");
            res.set("InternalName", "desktopeffects");
            if let Err(err) = res.compile() {
                panic!("failed to compile Windows resources: {err}");
            }
        }
    }
}
