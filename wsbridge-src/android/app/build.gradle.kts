plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.wsbridge"
    compileSdk = 34

    defaultConfig {
        applicationId = "org.wsbridge.app"
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }

    // The Rust binary is shipped as lib/<abi>/libwsbridge.so and has to be extracted
    // to the app's native library directory so that it can be executed.
    packaging { jniLibs { useLegacyPackaging = true } }
}
