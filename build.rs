use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=resources/hoshiplay.gresource.xml");
    println!("cargo:rerun-if-changed=resources/hoshiplay.svg");
    println!("cargo:rerun-if-changed=resources/tray-icon.svg");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let target = out_dir.join("hoshiplay.gresource");

    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir=resources")
        .arg(format!("--target={}", target.display()))
        .arg("resources/hoshiplay.gresource.xml")
        .status()
        .expect("Failed to execute glib-compile-resources (needed to embed SVG icons)");

    assert!(
        status.success(),
        "glib-compile-resources failed with status: {status}"
    );
}
