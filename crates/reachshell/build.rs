//! The flag that says where Windows may look for the libraries of the program
//! (threat 29).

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
        return Err("reachshell for Windows is built with the MSVC toolchain only".into());
    }
    // LOAD_LIBRARY_SEARCH_SYSTEM32, for the libraries the program file names.
    println!("cargo:rustc-link-arg-bin=reachshell=/DEPENDENTLOADFLAG:0x800");
    Ok(())
}
