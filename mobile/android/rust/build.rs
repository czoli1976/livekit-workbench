fn main() {
    println!("cargo:rustc-check-cfg=cfg(have_av2_decode)");
    println!("cargo:rustc-check-cfg=cfg(have_av2_encode)");
    println!("cargo:rerun-if-env-changed=LK_AV2_DIR");

    let mut have_av2_encode = false;
    if let Ok(av2_dir) = std::env::var("LK_AV2_DIR") {
        let dir = std::path::Path::new(&av2_dir);
        println!("cargo:rerun-if-changed={}", dir.join("lib/libsvtav2.so").display());
        println!("cargo:rerun-if-changed={}", dir.join("include/svt_av2_enc.h").display());
        if dir.join("lib/libdav2d.a").exists() || dir.join("lib/libdav2d.so").exists() {
            println!("cargo:rustc-cfg=have_av2_decode");
        }
        if dir.join("include/svt_av2_enc.h").exists()
            && dir.join("lib/libsvtav2.so").exists()
        {
            println!("cargo:rustc-cfg=have_av2_encode");
            have_av2_encode = true;
        }
    }

    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "android" {
        println!("cargo:rustc-link-lib=android");
        if have_av2_encode {
            println!("cargo:rerun-if-changed=src/encoder_config.c");
            let av2_dir = std::path::PathBuf::from(std::env::var("LK_AV2_DIR").unwrap());
            cc::Build::new()
                .file("src/encoder_config.c")
                .include(av2_dir.join("include"))
                .compile("av2call_encoder_config");
            // src/perf_hints.rs times the frames in these calls of the SDK
            for name in ["set_parameter", "init", "deinit", "send_picture", "get_packet"] {
                println!("cargo:rustc-link-arg=-Wl,--wrap=svt_av2_enc_{name}");
            }
        }
        // Newer Android versions have memory pages of 16 KB
        println!("cargo:rustc-link-arg=-Wl,-z,max-page-size=16384");
        webrtc_sys_build::configure_jni_symbols().unwrap();
    }
}
