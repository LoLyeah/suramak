plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// M13I: the packaged ABI is a build input. The shipping artifact stays
// arm64-v8a (the owner floor); `-PsuramakAbi=x86_64` exists only for the CI
// emulator smoke, which builds a debug APK and never uploads it to a release.
// scripts/android/build-apk.sh passes this and asserts the result with aapt.
val suramakAbi = (project.findProperty("suramakAbi") as String?) ?: "arm64-v8a"
require(suramakAbi == "arm64-v8a" || suramakAbi == "x86_64") {
    "unsupported suramakAbi '$suramakAbi' (arm64-v8a, x86_64)"
}

android {
    namespace = "app.suramak.spike"
    compileSdk = 35

    defaultConfig {
        applicationId = "app.suramak.spike"
        // minSdk 29 is the M13 floor (PLAN-M13-ANDROID §4); targetSdk is the
        // platform installed in the SDK (android-35) — keeping it equal to
        // compileSdk avoids the "targetSdk > compileSdk" AGP refusal.
        minSdk = 29
        targetSdk = 35
        // M13f: the same single Gradle module now carries mic recording (the
        // RECORD_AUDIO flow, the microphone FGS and the record bar).
        // `scripts/android/build-apk.sh` asserts this exact versionName with
        // `aapt dump badging`, which is what the owner checks before installing.
        // M13h: versionCode derives from the semver version (MAJOR*100000 +
        // MINOR*100 + PATCH; 0.4.1 → 401) and is kept in sync with
        // packaging/Info.plist by `scripts/bump_version.py` — monotonic for
        // future releases, always above the M13x debug sequence.
        versionCode = 1000
        versionName = "0.10.0"

        // arm64-v8a is what ships; x86_64 is the M13I emulator variant (a
        // debug, CI-only artifact). Gradle excludes every other ABI's jniLibs,
        // so a stale arm64 .so in the tree can never leak into the x86_64 APK.
        ndk {
            abiFilters += suramakAbi
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
        }
        release {
            // Never built in M13b (no signing, no packaging work — M13h).
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
        // M13d: the Kotlin shim is small enough to stay warning-free, and the
        // workorder makes that a gate. This turns any future warning in
        // `android/app/src/main/java/**` into a build failure.
        allWarningsAsErrors = true
    }

    buildFeatures {
        buildConfig = false
    }

    packaging {
        jniLibs {
            // Store the .so uncompressed and page-aligned (16 KB devices): the
            // loader maps it straight from the APK; zipalign handles alignment.
            useLegacyPackaging = false
        }
    }
}

dependencies {
    // GameActivity AAR. 3.0.5 is the version whose Java native-method table
    // matches the C++ glue vendored by android-activity 0.6.1 exactly — see
    // docs/reports/M13b.md §"Version pair" for the evidence (all 24 JNI
    // methods, including the 16-argument onTouchEventNative and the
    // keyboard/editor-action callbacks; 2.0.x lacks two of them and has a
    // 2-argument onTouchEventNative, so RegisterNatives aborts at startup).
    implementation("androidx.games:games-activity:3.0.5")
    // GameActivity extends AppCompatActivity, so an AppCompat theme (and the
    // Insets class its native code looks up) must be on the classpath.
    implementation("androidx.appcompat:appcompat:1.7.0")
    // M18.4: host JVM unit tests for tile state mapping, tap debounce, and
    // shared notification/tile intent constants.
    testImplementation("junit:junit:4.13.2")
}
