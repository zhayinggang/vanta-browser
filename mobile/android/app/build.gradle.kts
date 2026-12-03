plugins {
    id("com.android.application")
}

val vantaSdk = rootProject.layout.projectDirectory.dir("../../core-sdk/target/mobile/android")
val requiredSdkFiles = listOf(
    vantaSdk.file("kotlin/uniffi/vanta_core/vanta_core.kt"),
    vantaSdk.file("jniLibs/arm64-v8a/libvanta_core.so"),
)
val releaseSigningVariables = listOf(
    "VANTA_ANDROID_RELEASE_KEYSTORE",
    "VANTA_ANDROID_RELEASE_KEY_ALIAS",
    "VANTA_ANDROID_RELEASE_STORE_PASSWORD",
    "VANTA_ANDROID_RELEASE_KEY_PASSWORD",
).associateWith { providers.environmentVariable(it).orNull?.takeIf(String::isNotBlank) }
val releaseKeystore = releaseSigningVariables.getValue("VANTA_ANDROID_RELEASE_KEYSTORE")?.let(rootProject::file)
val missingReleaseSigningVariables = releaseSigningVariables.filterValues { it == null }.keys.toList()
val androidVersionCode = providers.environmentVariable("VANTA_ANDROID_VERSION_CODE").map { value ->
    val code = value.toIntOrNull()
    require(code != null && code in 1..2_100_000_000) {
        "VANTA_ANDROID_VERSION_CODE must be an integer from 1 to 2100000000."
    }
    code
}.orElse(1)
val upgradeAcceptance = providers.gradleProperty("vantaUpgradeAcceptance").orNull == "true"

android {
    namespace = "io.vanta.browser"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.vanta.browser"
        minSdk = 29
        targetSdk = 36
        versionCode = androidVersionCode.get()
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        testInstrumentationRunnerArguments["notClass"] =
            "io.vanta.browser.ChromiumProfileAcceptance,io.vanta.browser.BookmarkDesktopAcceptance"
        ndk.abiFilters.add("arm64-v8a")
    }

    signingConfigs {
        create("release") {
            storeFile = releaseKeystore
            keyAlias = releaseSigningVariables.getValue("VANTA_ANDROID_RELEASE_KEY_ALIAS")
            storePassword = releaseSigningVariables.getValue("VANTA_ANDROID_RELEASE_STORE_PASSWORD")
            keyPassword = releaseSigningVariables.getValue("VANTA_ANDROID_RELEASE_KEY_PASSWORD")
        }
    }
    buildTypes.named("release") {
        signingConfig = signingConfigs.getByName("release")
        if (upgradeAcceptance) applicationIdSuffix = ".upgrade"
    }
    testBuildType = if (upgradeAcceptance) "release" else "debug"

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets.named("main") {
        kotlin.directories += vantaSdk.dir("kotlin").asFile.path
        jniLibs.directories += vantaSdk.dir("jniLibs").asFile.path
    }
}

val validateReleaseSigning = tasks.register("validateVantaReleaseSigning") {
    doLast {
        check(missingReleaseSigningVariables.isEmpty()) {
            "Android release signing requires these environment variables: ${missingReleaseSigningVariables.joinToString()}."
        }
        check(releaseKeystore?.isFile == true && releaseKeystore.canRead()) {
            "VANTA_ANDROID_RELEASE_KEYSTORE must point to a readable keystore file."
        }
    }
}

tasks.matching { it.name in setOf("preReleaseBuild", "validateSigningRelease") }.configureEach {
    dependsOn(validateReleaseSigning)
}

val validateVantaSdk = tasks.register("validateVantaSdk") {
    doLast {
        requiredSdkFiles.forEach { artifact ->
            check(artifact.asFile.isFile && artifact.asFile.length() > 0) {
                "Missing T-207 Android SDK artifact ${artifact.asFile}. Build the mobile SDK before running Gradle."
            }
        }
    }
}

tasks.named("preBuild") {
    dependsOn(validateVantaSdk)
}

dependencies {
    // The AAR contains Android jnidispatch. The JVM JAR ships desktop natives.
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("junit:junit:4.13.2")
}
