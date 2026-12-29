import javax.inject.Inject

plugins {
    alias(libs.plugins.android)
    alias(libs.plugins.compose)
    alias(libs.plugins.licensee)
    alias(libs.plugins.serialization)
}

// This isn't the last word: the app gets its real name before anybody installs it. Then it changes
// here, in the folders of the code, in `android.rs`, and in `strings.xml`.
val packageName = "placeholder.phone"

/** What Android calls the app. `-PappId=` and `-PappName=` are for trying out how it will be called. */
val appId: String = providers.gradleProperty("appId").getOrElse(packageName)

/** The same version as everything else of it. */
val appVersion: Provider<String> =
    providers.fileContents(layout.projectDirectory.file("../../Cargo.toml")).asText.map { text ->
        Regex("(?m)^version = \"(.+)\"$").find(text)!!.groupValues[1]
    }

/** The processors of phones. The emulator on a PC needs `-Pabis=x86_64`. */
val abis: List<String> = providers.gradleProperty("abis").getOrElse("arm64-v8a").split(",")

android {
    namespace = packageName
    // The app still behaves like one for Android 16, see `targetSdk`.
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = appId
        manifestPlaceholders["name"] = providers.gradleProperty("appName").getOrElse("@string/app_name")
        minSdk = 29
        // From 37 on, an app has to ask before it may reach something in the same network.
        targetSdk = 36
        // Android only installs what has a higher number than what's there.
        versionCode = providers.gradleProperty("number").getOrElse("1").toInt()
        versionName = appVersion.get()
        ndk { abiFilters += abis }
    }

    // Whoever publishes the app has a key for that, and says where it is. Without one, it's signed with
    // the key for tests that everybody has. Android never lets one of the two replace the other.
    val key: String? = System.getenv("PHONE_KEY")
    if (key != null) {
        signingConfigs.create("release") {
            storeFile = file(key)
            storePassword = System.getenv("PHONE_KEY_PASSWORD")
            keyAlias = "release"
            keyPassword = System.getenv("PHONE_KEY_PASSWORD")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            signingConfig = signingConfigs.getByName(if (key != null) "release" else "debug")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    // The library is compressed, so the download is only half as large. Google's shop would do that by
    // itself, but the app isn't there.
    packaging.jniLibs.useLegacyPackaging = true

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        warningsAsErrors = true
        // These depend on the day and not on the code.
        disable += listOf("AndroidGradlePluginVersion", "GradleDependency", "NewerVersionAvailable")
        // See `targetSdk` and `abis`.
        disable += listOf("ChromeOsAbiSupport", "OldTargetApi")
    }

    testOptions {
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            // Android for these tests is large. So it's where everything else of Gradle's is.
            val folder = gradle.gradleUserHomeDir.resolve("robolectric").path
            it.systemProperty("maven.repo.local", folder)
            it.systemProperty("robolectric.pixelCopyRenderMode", "hardware")
        }
    }
}

kotlin {
    compilerOptions {
        allWarningsAsErrors = true
    }
}

// The same rule as in `deny.toml`: only permissive licences. Anything else is a decision for the owner.
licensee {
    allow("Apache-2.0")
    allow("BSD-3-Clause")
    allow("MIT")
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.androidx.activity)
    implementation(libs.androidx.core)
    implementation(libs.androidx.lifecycle)
    implementation(libs.androidx.lifecycle.process)
    implementation(libs.androidx.navigation)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material)
    implementation(libs.compose.ui)
    implementation(libs.coroutines)
    implementation(libs.serialization.json)

    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.compose.test)
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)

    debugImplementation(libs.compose.test.manifest)
}

/** Builds the half of the app that's written in Rust. */
@DisableCachingByDefault(because = "Cargo knows best what it has to do")
abstract class BuildRust
@Inject
constructor(private val exec: ExecOperations, private val files: FileSystemOperations) :
    DefaultTask() {
    /** What Android calls a processor, and what Rust calls it. */
    @get:Input abstract val targets: MapProperty<String, String>

    @get:Input abstract val leastSdk: Property<Int>

    @get:Input abstract val optimizes: Property<Boolean>

    @get:Internal abstract val ndk: DirectoryProperty

    @get:Internal abstract val workspace: DirectoryProperty

    @get:Internal abstract val built: DirectoryProperty

    @get:OutputDirectory abstract val libraries: DirectoryProperty

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        val tools = ndk.get().asFile.resolve("toolchains/llvm/prebuilt").listFiles()!!.single()
        val onWindows = System.getProperty("os.name").startsWith("Windows")
        val (script, program) = if (onWindows) ".cmd" to ".exe" else "" to ""
        for (target in targets.get().values) {
            val clang = tools.resolve("bin/$target${leastSdk.get()}-clang$script").path
            val name = target.replace('-', '_')
            exec.exec {
                workingDir(workspace)
                commandLine("cargo", "rustc", "--package", "sepulkit-mobile", "--lib", "--locked")
                args("--target", target, "--crate-type", "cdylib")
                if (optimizes.get()) args("--profile", "phone")
                environment("ANDROID_NDK_HOME", ndk.get().asFile.path)
                environment("AR_$name", tools.resolve("bin/llvm-ar$program").path)
                environment("CC_$name", clang)
                environment("CARGO_TARGET_${name.uppercase()}_LINKER", clang)
                environment("CARGO_TARGET_DIR", built.get().asFile.path)
            }
        }
        files.sync {
            into(libraries)
            for ((abi, target) in targets.get()) {
                val folder = if (optimizes.get()) "phone" else "debug"
                from(built.file("$target/$folder/libsepulkit_mobile.so")) { into(abi) }
            }
        }
    }
}

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar(Char::uppercase)
        val build = tasks.register<BuildRust>("build${name}Rust") {
            val all =
                mapOf("arm64-v8a" to "aarch64-linux-android", "x86_64" to "x86_64-linux-android")
            targets = all.filterKeys { it in abis }
            leastSdk = variant.minSdk.apiLevel
            optimizes = variant.buildType == "release"
            ndk = sdkComponents.ndkDirectory
            workspace = layout.projectDirectory.dir("../..")
            built = file(System.getenv("CARGO_TARGET_DIR") ?: "../../target")
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(build, BuildRust::libraries)
    }
}
