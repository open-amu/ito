//! Compile the pinned native inputs only on explicit opt-in. Source preparation
//! belongs to tools/native/fetch.py and must never happen during a Cargo build.

use std::{
    env,
    error::Error,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::PathBuf,
    process::Command,
};

// CMake reads CC and CXX only on the first configure of each build tree.
// Keep paths and flags out of directory names while preserving unset values.
fn compiler_cache_key() -> String {
    let mut key = DefaultHasher::new();
    for variable in ["CC", "CXX"] {
        println!("cargo::rerun-if-env-changed={variable}");
        env::var_os(variable).hash(&mut key);
    }
    format!("{:016x}", key.finish())
}

fn run(command: &mut Command, failure: &'static str) -> io::Result<()> {
    if !command.status()?.success() {
        return Err(io::Error::other(failure));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return Ok(());
    }
    let target_os = env::var("CARGO_CFG_TARGET_OS")?;
    if env::var("TARGET")? != env::var("HOST")? || !matches!(target_os.as_str(), "macos" | "linux")
    {
        return Err("the native probe requires a macOS or Linux host build".into());
    }
    for input in [
        "CMakeLists.txt",
        "cmake",
        "cpp",
        "include",
        "tests/native",
        "probe",
        "sources.lock",
        "vendor/libtorrent",
        "../../.gitmodules",
        "../../limits/bt_session_connections.inc",
        "../../limits/bt_session_rate.inc",
        "../../tools/native/verify.py",
        "../../tools/native/sources.py",
        "../../tools/native/peer_source.py",
        "../../tools/native/dht_source.py",
        "../../tools/native/handshake_source.py",
        "../../tools/native/boost.py",
        "../../target/native-src",
    ] {
        println!("cargo::rerun-if-changed={input}");
    }
    println!("cargo::rerun-if-env-changed=ITO_LT_SANITIZER");
    let sanitizer = env::var("ITO_LT_SANITIZER").unwrap_or_default();
    let runtime = match (target_os.as_str(), sanitizer.as_str()) {
        (_, "") => None,
        ("linux", "address") => Some("asan"),
        ("linux", "undefined") => Some("ubsan"),
        _ => return Err("unsupported native sanitizer".into()),
    };
    let compilers = compiler_cache_key();
    run(
        Command::new("python3").args(["-B", "../../tools/native/verify.py"]),
        "native sources unavailable or modified, run tools/native/fetch.py",
    )?;
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing build directory")?)
        .join("cmake")
        .join(runtime.unwrap_or("plain"))
        .join(compilers);
    let mut configure = cmake();
    configure
        .args(["-S", ".", "-G", "Unix Makefiles", "-B"])
        .arg(&out)
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg(format!("-DITO_SANITIZER={sanitizer}"));
    run(&mut configure, "native configuration failed")?;

    run(
        cmake()
            .arg("--build")
            .arg(&out)
            .args(["--target", "ito_lt", "--parallel"])
            .arg(env::var("NUM_JOBS")?),
        "native build failed",
    )?;
    println!(
        "cargo::rustc-link-search=native={}",
        out.join("lib").display()
    );
    println!("cargo::rustc-link-lib=static=ito_lt");
    println!("cargo::rustc-link-lib=static=torrent-rasterbar");
    if let Some(library) = runtime {
        println!("cargo::rustc-link-lib=dylib={library}");
    }
    if target_os == "macos" {
        println!("cargo::rustc-link-lib=dylib=c++");
        println!("cargo::rustc-link-lib=framework=CoreFoundation");
        println!("cargo::rustc-link-lib=framework=SystemConfiguration");
    } else {
        println!("cargo::rustc-link-lib=dylib=stdc++");
    }
    Ok(())
}

fn cmake() -> Command {
    let mut command = Command::new("cmake");
    // A developer shell must not inject headers or optional dependencies.
    for key in [
        "CMAKE_PREFIX_PATH",
        "CMAKE_TOOLCHAIN_FILE",
        "CMAKE_PROJECT_INCLUDE",
        "CFLAGS",
        "CXXFLAGS",
        "CPATH",
        "CPLUS_INCLUDE_PATH",
        "C_INCLUDE_PATH",
        "LDFLAGS",
    ] {
        command.env_remove(key);
    }
    command
}
