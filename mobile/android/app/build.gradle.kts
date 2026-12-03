plugins {
    id("com.android.application")
}

val vantaSdk = rootProject.layout.projectDirectory.dir("../../core-sdk/target/mobile/android")
val requiredSdkFiles = listOf(
    vantaSdk.file("kotlin/uniffi/vanta_core/vanta_core.kt"),
    vantaSdk.file("jniLibs/arm64-v8a/libvanta_core.so"),
)

android {
    namespace = "io.vanta.browser"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.vanta.browser"
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        testInstrumentationRunnerArguments["notClass"] = "io.vanta.browser.ChromiumProfileAcceptance"
        ndk.abiFilters.add("arm64-v8a")
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets.named("main") {
        kotlin.directories += vantaSdk.dir("kotlin").asFile.path
        jniLibs.directories += vantaSdk.dir("jniLibs").asFile.path
    }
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
