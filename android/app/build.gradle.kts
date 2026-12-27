plugins {
    id("com.android.application")
}

android {
    namespace = "io.github.czoli1976.av2receiver"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.github.czoli1976.av2receiver"
        minSdk = 26
        // From 37 on, reaching the local network needs a permission
        targetSdk = 36
        versionCode = 1
        versionName = "0.1"
        ndk { abiFilters += "arm64-v8a" }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // The Java half of the SDK's WebRTC, copied here by build.sh
    implementation(files("libs/libwebrtc.jar"))
}
