fn main() {
    println!("cargo:rerun-if-changed=assets/trimram.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");

    if cfg!(target_os = "windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/trimram.ico");
        res.set_language(0x0409); // English (United States)
        res.set("FileDescription", "TrimRAM");
        res.set("ProductName", "TrimRAM");
        res.set("CompanyName", "Tuanwara");
        res.set("LegalCopyright", "Copyright \u{00A9} 2026 Tuanwara");
        res.set("OriginalFilename", "TrimRAM.exe");
        res.set("InternalName", "TrimRAM");
        res.set("FileVersion", "1.0.0.0");
        res.set("ProductVersion", "1.0.0");
        if let Err(err) = res.compile() {
            panic!("Failed to embed Windows version/icon resource: {err}");
        }
    }
}
