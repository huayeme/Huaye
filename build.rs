use std::{env, path::Path};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        println!("cargo:rerun-if-changed=src/static/app.ico");
        let mut res = winres::WindowsResource::new();
        res.set("ProductName", "Comet")
            .set("FileDescription", "Comet Serial Workbench")
            .set("InternalName", "comet")
            .set("OriginalFilename", "comet.exe")
            .set_language(0x0409)
            .set_icon("src/static/app.ico")
            // Declare normal user execution so Windows does not virtualize file writes.
            .set_manifest(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges>
      <requestedExecutionLevel level="asInvoker" uiAccess="false" />
    </requestedPrivileges></security>
  </trustInfo>
</assembly>"#,
            );
        res.compile().unwrap();
        if env::var("CARGO_CFG_TARGET_ENV").unwrap() == "gnu" {
            // GNU linkers skip the archive member containing only Windows resources.
            let output = env::var_os("OUT_DIR").unwrap();
            let resource = Path::new(&output).join("resource.o");
            println!("cargo:rustc-link-arg-bin=comet={}", resource.display());
        }
    }
}
