import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "com.nichokas.sdat"
    compileSdk = 37
    ndkVersion = "27.1.12297006"
    defaultConfig {
        applicationId = "com.nichokas.sdat"
        minSdk = 33
        targetSdk = 37
        versionCode = 26
        versionName = "4.6.0"
    }
    // One APK per ABI (the only two the Rust core is built for): a phone installs just its own copy of the core.
    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = false
        }
    }
    // Release signing comes only from the environment (GitHub Actions secrets); without it the release APK is unsigned.
    val keystore = providers.environmentVariable("SDAT_KEYSTORE").orNull
    val release = keystore?.let {
        signingConfigs.create("release") {
            storeFile = file(it)
            storePassword = providers.environmentVariable("SDAT_KEYSTORE_PASSWORD").get()
            keyAlias = providers.environmentVariable("SDAT_KEY_ALIAS").get()
            keyPassword = providers.environmentVariable("SDAT_KEY_PASSWORD").get()
        }
    }
    // Only the release workflow sets SENTRY_DSN; without it the app never starts Sentry and hides its consent prompt.
    val sentryDsn = providers.environmentVariable("SENTRY_DSN").orElse("").get().replace("\"", "")
    buildTypes {
        debug {
            buildConfigField("String", "SENTRY_DSN", "\"\"")
        }
        release {
            buildConfigField("String", "SENTRY_DSN", "\"$sentryDsn\"")
            signingConfig = release
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    // Robolectric renders Compose screenshots on the JVM and needs the app's fonts and drawables.
    testOptions.unitTests.isIncludeAndroidResources = true
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }
}

/** Builds libtonearm_ffi.so and its UniFFI Kotlin bindings; neither is committed. */
// Cacheable so a build with an unchanged core (most Android PRs) reuses main's output instead of two
// minutes of fat LTO. The toolchain is an input, so a new rustc or NDK still rebuilds.
@CacheableTask
abstract class BuildRustCore : DefaultTask() {
    @get:Inject abstract val exec: ExecOperations
    @get:InputFiles @get:PathSensitive(PathSensitivity.RELATIVE) abstract val sources: ConfigurableFileCollection
    @get:Input abstract val toolchain: Property<String>
    @get:Input abstract val environment: MapProperty<String, String>
    @get:Internal abstract val script: RegularFileProperty
    @get:OutputDirectory abstract val jniLibs: DirectoryProperty
    @get:OutputDirectory abstract val bindings: DirectoryProperty

    @TaskAction
    fun run() {
        exec.exec {
            commandLine(script.get().asFile.absolutePath)
            environment("ANDROID_JNI_DIR", jniLibs.get().asFile.absolutePath)
            environment("ANDROID_KOTLIN_DIR", bindings.get().asFile.absolutePath)
        }
    }
}

val repo = rootProject.layout.projectDirectory.dir("..")
val buildRustCore = tasks.register<BuildRustCore>("buildRustCore") {
    val configuredNdkVersion = android.ndkVersion
    script.set(repo.file("scripts/build-rust-android.sh"))
    sources.from(
        repo.file("scripts/build-rust-android.sh"),
        repo.file("Cargo.toml"),
        repo.file("Cargo.lock"),
        repo.dir("sdat-core").asFileTree.matching { exclude("**/target/**") },
    )
    toolchain.set(
        providers.exec { commandLine("rustc", "-vV") }.standardOutput.asText
            .map { "$it\nndk $configuredNdkVersion" },
    )
    // The script reads these from the environment, so they must be part of the cache key.
    for (name in listOf(
        "ANDROID_API",
        "ANDROID_NDK_HOME",
        "RUSTFLAGS",
        "CARGO_PROFILE_RELEASE_LTO",
        "CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
        "SDAT_LASTFM_API_KEY",
        "SDAT_LASTFM_SECRET",
        "SDAT_GOOGLE_CLIENT_ID",
        "SDAT_GOOGLE_CLIENT_SECRET",
    )) {
        environment.put(name, providers.environmentVariable(name).orElse(""))
    }
    jniLibs.set(layout.buildDirectory.dir("generated/rust/jniLibs"))
    bindings.set(layout.buildDirectory.dir("generated/rust/kotlin"))
}

androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addGeneratedSourceDirectory(buildRustCore, BuildRustCore::jniLibs)
        variant.sources.kotlin?.addGeneratedSourceDirectory(buildRustCore, BuildRustCore::bindings)
        // Pure code that benchmarks/android-glass compiles too, so the benchmark lays out what the app does.
        variant.sources.kotlin?.addStaticSourceDirectory("src/shared/kotlin")
    }
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material3)
    implementation(libs.compose.ui.tooling.preview)
    implementation(libs.activity.compose)
    implementation(libs.navigation3.ui)
    implementation(libs.coroutines.android)
    implementation(libs.coil.compose)
    implementation(libs.coil.network)
    implementation(libs.media3.exoplayer)
    implementation(libs.media3.hls)
    implementation(libs.media3.session)
    implementation(libs.jna) { artifact { type = "aar" } }
    implementation(libs.zxing.core)
    implementation(libs.sentry.android.core)
    implementation(libs.material.color.utilities)
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.compose.ui.test.junit4)
    debugImplementation(libs.compose.ui.test.manifest)
    // Renders @Preview in Android Studio; debug only.
    debugImplementation(libs.compose.ui.tooling)
    // android.jar only stubs org.json; the APK uses the platform copy.
    testImplementation(libs.org.json)
}
