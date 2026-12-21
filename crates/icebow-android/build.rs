//! Android's shared runtime supports both 4 KB and 16 KB page sizes, packs its
//! dynamic relocations, and carries the `libnsh.so` soname expected by `Native.java`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-soname,libnsh.so");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,common-page-size=16384");
        println!("cargo:rustc-link-arg-cdylib=-Wl,--pack-dyn-relocs=android");
        println!("cargo:rustc-link-arg-cdylib=-Wl,--strip-all");
    }
}
