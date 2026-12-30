fn main() {
    println!("cargo:rustc-check-cfg=cfg(have_av2_decode)");
    println!("cargo:rustc-check-cfg=cfg(have_av2_encode)");
    println!("cargo:rerun-if-env-changed=LK_AV2_DIR");

    if let Ok(av2_dir) = std::env::var("LK_AV2_DIR") {
        let dir = std::path::Path::new(&av2_dir);
        for lib in [
            "lib/libsvtav2.so",
            "lib/libsvtav2.dylib",
            "lib/libdav2d.a",
            "lib/libdav2d.so",
            "lib/libdav2d.dylib",
        ] {
            println!("cargo:rerun-if-changed={}", dir.join(lib).display());
        }
        println!(
            "cargo:rerun-if-changed={}",
            dir.join("include/svt_av2_enc.h").display()
        );
        if dir.join("lib/libdav2d.a").exists()
            || dir.join("lib/libdav2d.so").exists()
            || dir.join("lib/libdav2d.dylib").exists()
        {
            println!("cargo:rustc-cfg=have_av2_decode");
        }
        if dir.join("include/svt_av2_enc.h").exists()
            && (dir.join("lib/libsvtav2.so").exists()
                || dir.join("lib/libsvtav2.dylib").exists()
                || dir.join("lib/libsvtav2.a").exists())
        {
            println!("cargo:rustc-cfg=have_av2_encode");
        }
    }
}
