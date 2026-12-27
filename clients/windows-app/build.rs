//! Put the icon, the manifest and the version info into Freefall.exe.
//!
//! Microsoft's resource compiler does it: rc.exe comes with the Windows SDK,
//! which the MSVC linker needs anyway, so this takes no build crate. Set `RC`
//! to use another one (llvm-rc takes the same arguments). Elsewhere, and for
//! other targets, this does nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/freefall.ico");
    println!("cargo:rerun-if-changed=packaging/Freefall.exe.manifest");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkVerBinPath");
    let msvc = env("CARGO_CFG_TARGET_OS") == "windows" && env("CARGO_CFG_TARGET_ENV") == "msvc";
    if !cfg!(windows) || !msvc {
        return;
    }
    let out = PathBuf::from(env("OUT_DIR"));
    let (script, res) = (out.join("freefall.rc"), out.join("freefall.res"));
    std::fs::write(&script, resources()).expect("write freefall.rc");
    let rc = find_rc().expect("no rc.exe: install the Windows SDK, or set RC to the path of rc.exe or llvm-rc.exe");
    // Run in the package folder: the script names its files relative to it, so
    // no path of this machine is in the script.
    let done = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .current_dir(env("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}", rc.display()));
    let said = String::from_utf8_lossy(&done.stdout) + String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{} failed: {said}", rc.display());
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// The resource script. Numbers instead of winver.h's names, so rc.exe needs
/// no include folder.
fn resources() -> String {
    let part = |p: &str| env(&format!("CARGO_PKG_VERSION_{p}"));
    let numbers = format!("{},{},{},0", part("MAJOR"), part("MINOR"), part("PATCH"));
    let version = env("CARGO_PKG_VERSION");
    // 1 ICON: Windows shows the icon with the lowest id for the file itself.
    // 1 24: the manifest (RT_MANIFEST) of a program.
    // 0x40004: for Windows NT and later; 1: an application.
    // 040904B0 and 0x409, 1200: English text in UTF-16.
    format!(
        r#"#pragma code_page(65001)
1 ICON "packaging/freefall.ico"
1 24 "packaging/Freefall.exe.manifest"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3F
FILEFLAGS 0
FILEOS 0x40004
FILETYPE 1
FILESUBTYPE 0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Freefall"
      VALUE "FileDescription", "Freefall"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "Freefall"
      VALUE "LegalCopyright", "MIT License"
      VALUE "OriginalFilename", "Freefall.exe"
      VALUE "ProductName", "Freefall"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}

/// `RC`, the SDK of this developer prompt, or the newest installed SDK.
fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC") {
        return Some(rc.into());
    }
    let host = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let here = |bin: &Path| Some(bin.join(host).join("rc.exe")).filter(|rc| rc.is_file());
    if let Some(rc) = std::env::var_os("WindowsSdkVerBinPath").and_then(|bin| here(Path::new(&bin))) {
        return Some(rc);
    }
    let kits = installed_kits()
        .or_else(|| std::env::var_os("ProgramFiles(x86)").map(|p| Path::new(&p).join("Windows Kits").join("10")))?;
    let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(kits.join("bin"))
        .ok()?
        .flatten()
        .filter_map(|dir| {
            // "10.0.26100.0", compared as numbers.
            let version = dir
                .file_name()
                .to_str()?
                .split('.')
                .map(|n| n.parse().ok())
                .collect::<Option<_>>()?;
            Some((version, here(&dir.path())?))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, rc)| rc)
}

/// Where the Windows SDK's installer says it put the SDK.
fn installed_kits() -> Option<PathBuf> {
    let key = r"HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots";
    let said = Command::new("reg")
        .args(["query", key, "/v", "KitsRoot10", "/reg:32"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    let (_, path) = text.split_once("REG_SZ")?;
    Some(PathBuf::from(path.trim())).filter(|p| p.is_dir())
}
