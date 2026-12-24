//! Embeds the icon, manifest and version information in the Windows program.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_CFG_WINDOWS").is_none() || env::var_os("CARGO_FEATURE_GUI").is_none() {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Load DLLs only from System32, not from the download folder.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }

    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).parent().unwrap().to_owned();
    let icon = root.join("docs/banana.ico");
    let manifest = root.join("BananaLinuxFlasher.manifest");
    for file in [&icon, &manifest] {
        println!("cargo:rerun-if-changed={}", file.display());
    }
    // Resource scripts take a backslash as an escape character.
    let quote = |path: &Path| path.display().to_string().replace('\\', "/");
    let part = |name: &str| env::var(format!("CARGO_PKG_VERSION_{name}")).unwrap();
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = [part("MAJOR"), part("MINOR"), part("PATCH"), "0".into()].join(",");
    let script = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "BananaLinux Flasher"
      VALUE "ProductName", "BananaLinux Flasher"
      VALUE "OriginalFilename", "BananaLinuxFlasher.exe"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = quote(&icon),
        manifest = quote(&manifest),
    );
    let path = Path::new(&env::var("OUT_DIR").unwrap()).join("windows.rc");
    std::fs::write(&path, script).unwrap();
    embed_resource::compile_for(path, ["BananaLinuxFlasher"], embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
