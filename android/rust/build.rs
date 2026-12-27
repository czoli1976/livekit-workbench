fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "android" {
        println!("cargo:rustc-link-lib=android");
        // Newer Android versions have memory pages of 16 KB
        println!("cargo:rustc-link-arg=-Wl,-z,max-page-size=16384");
        webrtc_sys_build::configure_jni_symbols().unwrap();
    }
}
