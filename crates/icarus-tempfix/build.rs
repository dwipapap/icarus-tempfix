fn main() {
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("ProductName", "Press Play Icarus V2 NearLink Fix");
        res.set(
            "FileDescription",
            "Press Play Icarus V2 NearLink sleep/standby polling rate daemon",
        );
        res.set("CompanyName", "Press Play Icarus V2 Community");
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows version resource: {err}");
        }
    }
}
