//! What the Windows program file carries besides its code: icon, version and
//! manifest, and the flag that says where Windows may look for its libraries.

use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    // What is built for, not what this script runs on.
    if std::env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    if std::env::var("CARGO_CFG_TARGET_ENV")? != "msvc" {
        // Another linker does not know the flag, and the program would load a
        // library that somebody put beside it.
        return Err("the app for Windows is built with the MSVC toolchain only".into());
    }
    // LOAD_LIBRARY_SEARCH_SYSTEM32, for the libraries the program file names.
    println!("cargo:rustc-link-arg-bin=reachshell-app=/DEPENDENTLOADFLAG:0x800");
    resources()
}

/// Rights: those of whoever starts it. Naming a level also keeps Windows from
/// guessing by the file name that this is an installer. That there is a manifest
/// at all has a use too: by Microsoft's documentation Windows then ignores a file
/// or directory `reachshell-app.exe.local` beside the program, which otherwise
/// redirects libraries, those asked for by their path included. The link flag and
/// the call in `platform` do not cover that. (A machine-wide setting,
/// `DevOverrideEnable`, brings it back; only an administrator can make it.)
#[cfg(windows)]
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

#[cfg(windows)]
fn resources() -> Result<(), Box<dyn Error>> {
    let icon = "../../assets/reachshell.ico";
    println!("cargo:rerun-if-changed={icon}");
    winresource::WindowsResource::new()
        .set_icon(icon)
        .set("ProductName", "reachshell")
        .set("FileDescription", "reachshell")
        .set("OriginalFilename", "reachshell-app.exe")
        .set_manifest(MANIFEST)
        .compile_for("reachshell-app")?;
    Ok(())
}

/// Checking the code for Windows from another system needs no resources, and
/// the resource compiler is not there.
#[cfg(not(windows))]
fn resources() -> Result<(), Box<dyn Error>> {
    println!("cargo:warning=no icon, version or manifest: these are made on Windows only");
    Ok(())
}
