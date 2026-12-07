// Top-level build file where you can add configuration options common to all sub-projects/modules.
plugins {
    alias(libs.plugins.android.application) apply false
}

val hirakuAndroidTargetDir = layout.projectDirectory.dir("../../target/hiraku_build/android")
layout.buildDirectory.set(hirakuAndroidTargetDir.dir("root"))

subprojects {
    layout.buildDirectory.set(hirakuAndroidTargetDir.dir(project.name))
}