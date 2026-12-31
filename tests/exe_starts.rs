//! Regression: pak.exe must still start with its release files beside it.
//! Windows reads "<exe>.manifest" next to an exe as a side-by-side application
//! manifest and refuses to start the program, so release files must not use
//! that name (see release::metadata_names).

use std::{fs, process::Command};

#[test]
fn exe_starts_with_its_release_files_beside_it() {
    let dir = std::env::temp_dir().join(format!("pak-exe-start-{}", std::process::id()));
    let home = dir.join("home"); // keep ~/.pak out of it
    fs::create_dir_all(&home).unwrap();
    let exe = dir.join("pak-windows-x86_64.exe");
    fs::copy(env!("CARGO_BIN_EXE_pak"), &exe).unwrap();
    // The names release::metadata_names gives for this asset (its unit test checks them).
    fs::write(dir.join("pak-windows-x86_64.exe.release"),
              "product=pak\nversion=0.0.0\nasset=x\nsha256=00\n").unwrap();
    fs::write(dir.join("pak-windows-x86_64.exe.release.sig"), "00").unwrap();

    let out = Command::new(&exe).arg("version").env("PAK_HOME", &home).output().unwrap();
    assert!(out.status.success(), "pak.exe did not start: {:?}", out.status);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("pak "));
    fs::remove_dir_all(dir).unwrap();
}
