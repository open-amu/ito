//! Compile the pinned native inputs only on explicit opt-in. Source preparation
//! belongs to tools/native/fetch.py and must never happen during a Cargo build.

#[path = "build/mobile.rs"]
mod mobile;
#[path = "build/msvc.rs"]
mod msvc;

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
fn compiler_cache_key(msvc: bool, mobile: Option<&mobile::Mobile>) -> String {
    let mut key = DefaultHasher::new();
    // A different generated header set could leave stale includes in
    // the tree. Keep the strict overlay inventory in both directions.
    include_bytes!("../../tools/native/handshake_source.py").hash(&mut key);
    if let Some(selected) = mobile {
        selected.hash(&mut key);
    }
    for variable in ["CC", "CXX"] {
        println!("cargo::rerun-if-env-changed={variable}");
        env::var_os(variable).hash(&mut key);
    }
    if msvc {
        for variable in [
            "VCToolsInstallDir",
            "VSLANG",
            "VCToolsVersion",
            "WindowsSdkDir",
            "WindowsSDKVersion",
            "INCLUDE",
            "LIB",
            "PYTHON3",
        ] {
            println!("cargo::rerun-if-env-changed={variable}");
            env::var_os(variable).hash(&mut key);
        }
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
    let target = env::var("TARGET")?;
    let msvc = target_os == "windows" && target == "x86_64-pc-windows-msvc";
    let host = env::var("HOST")?;
    let mobile = mobile::Mobile::select(&host, &target, &target_os)?;
    if mobile.is_none()
        && (target != host || !(msvc || matches!(target_os.as_str(), "macos" | "linux")))
    {
        return Err("expected a native macOS, Linux or Windows x64 MSVC host build".into());
    }
    for input in [
        "build/msvc.rs",
        "build/mobile.rs",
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
        "../../limits/bt_session_slots.inc",
        "../../limits/bt_metainfo_bytes.inc",
        "../../limits/bt_bencode_tokens.inc",
        "../../limits/bt_piece_bytes.inc",
        "../../limits/bt_piece_count.inc",
        "../../tools/native/verify.py",
        "../../tools/native/sources.py",
        "../../tools/native/peer_source.py",
        "../../tools/native/dht_source.py",
        "../../tools/native/dht_transactions.py",
        "../../tools/native/handshake_source.py",
        "../../tools/native/asio_source.py",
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
        ("windows", "address") => Some("clang_rt.asan_dynamic-x86_64"),
        _ => return Err("unsupported native sanitizer".into()),
    };
    let compilers = compiler_cache_key(msvc, mobile.as_ref());
    let python = if msvc {
        msvc::python()?
    } else {
        "python3".into()
    };
    run(
        Command::new(&python).args(["-B", "../../tools/native/verify.py"]),
        "native sources unavailable or modified, run tools/native/fetch.py",
    )?;
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing build directory")?)
        .join("cmake")
        .join(if msvc && runtime.is_some() {
            "asan"
        } else {
            runtime.unwrap_or("plain")
        })
        .join(compilers);
    let mut configure = cmake();
    configure
        .args([
            "-S",
            ".",
            "-G",
            if msvc { "Ninja" } else { "Unix Makefiles" },
            "-B",
        ])
        .arg(&out)
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg(format!("-DITO_SANITIZER={sanitizer}"));
    if msvc {
        configure
            .arg(format!(
                "-DPython3_EXECUTABLE:FILEPATH={}",
                python.display()
            ))
            .arg("-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL")
            .arg("-DCMAKE_MSVC_DEBUG_INFORMATION_FORMAT=Embedded")
            .args(["-DCMAKE_C_COMPILER=cl.exe", "-DCMAKE_CXX_COMPILER=cl.exe"]);
    }
    if let Some(mobile) = &mobile {
        mobile.configure(&mut configure);
    }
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
    if msvc {
        for library in [
            "bcrypt", "mswsock", "ws2_32", "iphlpapi", "crypt32", "advapi32",
        ] {
            println!("cargo::rustc-link-lib=dylib={library}");
        }
        if sanitizer == "address" {
            println!("cargo::rustc-link-lib=dylib=dbghelp");
            println!(
                "cargo::rustc-link-lib=static:-bundle=clang_rt.asan_dynamic_runtime_thunk-x86_64"
            );
        }
    } else if let Some(mobile) = mobile {
        mobile.link();
    } else if target_os == "macos" {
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
        "CL",
        "_CL_",
        "LINK",
        "_LINK_",
    ] {
        command.env_remove(key);
    }
    command
}
