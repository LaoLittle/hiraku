plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
}

android {
    namespace = "org.hiraku.hirakuandroid"
    compileSdk = 35

    defaultConfig {
        applicationId = "org.galaku.hiraku.launcher"
        minSdk = 30
        targetSdk = 35
        versionCode = providers.gradleProperty("hirakuVersionCode").orNull?.toIntOrNull() ?: 2
        versionName = providers.gradleProperty("hirakuVersionName").orNull
            ?.takeIf { it.isNotBlank() } ?: "0.1.8"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        prefab = false
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDir(
                providers.gradleProperty("hirakuRuntimeDir")
                    .orElse(layout.projectDirectory.dir("../../../target/hiraku_build/android/jniLibs").asFile.absolutePath)
            )
            assets.srcDir(
                providers.gradleProperty("hirakuRuntimeAssetsDir")
                    .orElse(layout.projectDirectory.dir("../../../target/hiraku_build/android/assets").asFile.absolutePath)
            )
        }
    }

    packaging {
        jniLibs {
            keepDebugSymbols += "**/*.so"
        }
    }
}

dependencies {
    implementation(libs.androidx.appcompat)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.games.activity)
    implementation(libs.androidx.annotation)
}
