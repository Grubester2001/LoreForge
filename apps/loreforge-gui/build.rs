//! Build script: embeds the icon and version information into the Windows executable.
//!
//! Linux ELF binaries have no icon resource; the window icon is set at runtime instead and the
//! desktop launcher icon ships in `assets/linux`.

use std::env;
use std::io;

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=../../assets/icons/loreforge.ico");

    // Check the *target* OS, not the host, so cross-compiling from Windows to Linux skips this.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../assets/icons/loreforge.ico")
            .set("ProductName", "LoreForge")
            .set("FileDescription", "LoreForge e-book and audiobook manager")
            .compile()?;
    }
    Ok(())
}
