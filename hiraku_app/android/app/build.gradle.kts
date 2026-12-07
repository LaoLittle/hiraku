plugins {
    alias(libs.plugins.android.application)
}

val releaseKeystorePath = providers.environmentVariable("ANDROID_KEYSTORE_PATH").orNull
    ?.takeIf { it.isNotBlank() }
val hasReleaseSigning = releaseKeystorePath != null &&
    !providers.environmentVariable("ANDROID_KEYSTORE_PASSWORD").orNull.isNullOrBlank() &&
    !providers.environmentVariable("ANDROID_KEY_ALIAS").orNull.isNullOrBlank() &&
    !providers.environmentVariable("ANDROID_KEY_PASSWORD").orNull.isNullOrBlank()

android {
    namespace = "org.hiraku.hirakuandroid"
    compileSdk {
        version = release(37)
    }

    defaultConfig {
        applicationId = "org.hiraku.hirakuandroid"
        minSdk = 30
        targetSdk = 37
        versionCode = providers.gradleProperty("hirakuVersionCode").orNull?.toIntOrNull() ?: 1
        versionName = providers.gradleProperty("hirakuVersionName").orNull
            ?.takeIf { it.isNotBlank() } ?: "1.0"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(releaseKeystorePath!!)
                storePassword = providers.environmentVariable("ANDROID_KEYSTORE_PASSWORD").get()
                keyAlias = providers.environmentVariable("ANDROID_KEY_ALIAS").get()
                keyPassword = providers.environmentVariable("ANDROID_KEY_PASSWORD").get()
            }
        }
    }

    buildTypes {
        release {
            optimization {
                enable = false
            }
            signingConfig = if (hasReleaseSigning) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    buildFeatures {
        prefab = false
    }
    sourceSets {
        getByName("main") {
            jniLibs.directories.add(
                rootProject.layout.projectDirectory
                    .dir("../../target/hiraku_build/android/jniLibs")
                    .asFile
                    .path
            )
        }
    }
}

dependencies {
    implementation(libs.androidx.appcompat)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.games.activity)
    implementation(libs.material)
    testImplementation(libs.junit)
    androidTestImplementation(libs.androidx.espresso.core)
    androidTestImplementation(libs.androidx.junit)
}