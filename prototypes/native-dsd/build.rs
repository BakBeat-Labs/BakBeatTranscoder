// SPDX-License-Identifier: MPL-2.0

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/Brepro");
        println!("cargo:rustc-link-arg=/PDBALTPATH:%_PDB%");
    }
}
