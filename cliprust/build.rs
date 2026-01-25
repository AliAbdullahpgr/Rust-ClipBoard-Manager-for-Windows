fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    #[cfg(windows)]
    {
        use std::path::Path;

        let icon_path = "assets/icon.ico";
        if Path::new(icon_path).exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon(icon_path);
            let _ = res.compile();
        }
    }
}
