plugins {
    alias(libs.plugins.android) apply false
    alias(libs.plugins.compose) apply false
    alias(libs.plugins.roborazzi) apply false
    alias(libs.plugins.serialization) apply false
}

// Everything that's built is in Cargo's folder. So whoever moves that one moves all of it.
val target: File = System.getenv("CARGO_TARGET_DIR")?.let(::File) ?: rootDir.resolve("../target")

allprojects {
    layout.buildDirectory = target.resolve("gradle/${if (this == rootProject) "root" else name}")
}
