const MANIFEST_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
    version="1.0.0.0"
    processorArchitecture="*"
    name="PressPlay.IcarusV2NearLinkUtility"
    type="win32"
  />
  <description>Press Play — Icarus V2 NearLink Utility</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Press Play — Icarus V2 NearLink Utility");
        res.set(
            "FileDescription",
            "Official Polling Rate Stability Utility for Press Play Icarus V2 NearLink",
        );
        res.set("CompanyName", "Press Play Indonesia");
        res.set("LegalCopyright", "Copyright © 2026 Press Play Indonesia");
        res.set("OriginalFilename", "icarus-v2-nearlink-utility.exe");
        res.set("InternalName", "icarus-v2-nearlink-utility");
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        // Write manifest to a file so winresource emits `1 24 "path"` directly;
        // `set_manifest` prefixes each line with a leading space, which violates
        // XML 1.0's rule that `<?xml ...?>` must start at byte 0.
        let out_dir = std::path::PathBuf::from(
            std::env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"),
        );
        let manifest_path = out_dir.join("icarus-v2-nearlink-utility.manifest");
        if let Err(err) = std::fs::write(&manifest_path, MANIFEST_XML) {
            println!("cargo:warning=failed to write Windows manifest file: {err}");
        } else {
            res.set_manifest_file(&manifest_path.to_string_lossy());
        }
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows version resource: {err}");
        }
    }
}
