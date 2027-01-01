//! Accept only the three explicit mobile targets. The target SDK and
//! toolchain participate in CMake cache identity before configuration.

use std::{env, error::Error, fs, path::PathBuf, process::Command};

#[derive(Hash)]
pub(super) enum Mobile {
    Apple { sdk: &'static str, minimum: String },
    Android { ndk: PathBuf, host: &'static str },
}

impl Mobile {
    pub(super) fn select(
        host: &str,
        target: &str,
        os: &str,
    ) -> Result<Option<Self>, Box<dyn Error>> {
        let darwin = matches!(host, "aarch64-apple-darwin" | "x86_64-apple-darwin");
        match (os, target) {
            ("ios", "aarch64-apple-ios" | "aarch64-apple-ios-sim") if darwin => {
                println!("cargo::rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
                // The current SDK's libc++ rejects targets older than iOS 15.
                let minimum = match env::var("IPHONEOS_DEPLOYMENT_TARGET") {
                    Ok(value) => value,
                    Err(env::VarError::NotPresent) => "15.0".into(),
                    Err(error) => return Err(error.into()),
                };
                let version = minimum
                    .split('.')
                    .map(str::parse::<u16>)
                    .collect::<Result<Vec<_>, _>>()?;
                if version.len() > 3
                    || version.first().is_none_or(|major| *major < 15)
                    || !minimum.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                {
                    return Err("invalid iOS deployment target".into());
                }
                let sdk = if target.ends_with("-sim") {
                    "iphonesimulator"
                } else {
                    "iphoneos"
                };
                Ok(Some(Self::Apple { sdk, minimum }))
            }
            ("android", "aarch64-linux-android")
                if darwin || host == "x86_64-unknown-linux-gnu" =>
            {
                println!("cargo::rerun-if-env-changed=ANDROID_NDK_HOME");
                let ndk =
                    PathBuf::from(env::var_os("ANDROID_NDK_HOME").ok_or("missing Android NDK")?);
                if !ndk.is_absolute() || !ndk.join("build/cmake/android.toolchain.cmake").is_file()
                {
                    return Err("expected the Android NDK toolchain".into());
                }
                let properties = ndk.join("source.properties");
                println!("cargo::rerun-if-changed={}", properties.display());
                if !fs::read_to_string(properties)?
                    .lines()
                    .any(|line| line.trim() == "Pkg.Revision = 27.2.12479018")
                {
                    return Err("expected Android NDK r27c".into());
                }
                let host = if darwin {
                    "darwin-x86_64"
                } else {
                    "linux-x86_64"
                };
                Ok(Some(Self::Android { ndk, host }))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn configure(&self, command: &mut Command) {
        for key in ["CC", "CXX", "SDKROOT", "MACOSX_DEPLOYMENT_TARGET"] {
            command.env_remove(key);
        }
        match self {
            Self::Apple { sdk, minimum } => {
                command
                    .args(["-DCMAKE_SYSTEM_NAME=iOS", "-DCMAKE_OSX_ARCHITECTURES=arm64"])
                    .arg(format!("-DCMAKE_OSX_SYSROOT={sdk}"))
                    .arg(format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={minimum}"));
            }
            Self::Android { ndk, .. } => {
                command
                    .arg(format!(
                        "-DCMAKE_TOOLCHAIN_FILE={}",
                        ndk.join("build/cmake/android.toolchain.cmake").display()
                    ))
                    .args([
                        "-DANDROID_ABI=arm64-v8a",
                        "-DANDROID_PLATFORM=android-24",
                        "-DANDROID_STL=c++_static",
                    ]);
            }
        }
    }

    pub(super) fn link(&self) {
        match self {
            Self::Apple { .. } => {
                println!("cargo::rustc-link-lib=dylib=c++");
                println!("cargo::rustc-link-lib=framework=CoreFoundation");
                println!("cargo::rustc-link-lib=framework=SystemConfiguration");
            }
            Self::Android { ndk, host } => {
                let lib = ndk
                    .join("toolchains/llvm/prebuilt")
                    .join(host)
                    .join("sysroot/usr/lib/aarch64-linux-android");
                // The parent contains libc.a as well as the C++ archives.
                // Resolve platform libraries from the API stubs first.
                println!(
                    "cargo::rustc-link-search=native={}",
                    lib.join("24").display()
                );
                println!("cargo::rustc-link-search=native={}", lib.display());
                println!("cargo::rustc-link-lib=static=c++_static");
                println!("cargo::rustc-link-lib=static=c++abi");
                println!("cargo::rustc-link-lib=dylib=log");
            }
        }
    }
}
