use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(icebow_tsnet_ffi)");
    println!("cargo:rerun-if-env-changed=ICEBOW_TSNET_LIB_DIR");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "ios" && target_os != "android" {
        return;
    }

    let target = std::env::var("TARGET").unwrap_or_default();
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let repo_root = manifest_dir.parent().and_then(|p| p.parent()).map(PathBuf::from);

    let candidate_dir = std::env::var_os("ICEBOW_TSNET_LIB_DIR").map(PathBuf::from).or_else(|| {
        let root = repo_root.as_ref()?;
        Some(root.join("build").join("tsnet").join("mobile").join(&target))
    });

    let Some(dir) = candidate_dir else {
        return;
    };
    let (lib_file, link_kind) =
        if target_os == "ios" { ("libicebow_tsnet.a", "static") } else { ("libicebow_tsnet.so", "dylib") };
    let artifact = dir.join(lib_file);
    println!("cargo:rerun-if-changed={}", artifact.display());
    if !artifact.is_file() {
        return;
    }

    println!("cargo:rustc-cfg=icebow_tsnet_ffi");
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib={link_kind}=icebow_tsnet");

    if target_os == "ios" {
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=framework=Network");
        println!("cargo:rustc-link-lib=resolv");
    } else if target_os == "android" {
        println!("cargo:rustc-link-lib=log");
        println!("cargo:rustc-link-lib=dl");
    }
}
