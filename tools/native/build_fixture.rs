//! Exercise the real build script without a shell or installed native tools.
//! Record argument boundaries even when an interpreter path contains spaces.

use std::{env, fs::OpenOptions, io::Write, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args();
    let program = args.next().expect("fixture name");
    let tool = Path::new(&program)
        .file_stem()
        .and_then(|name| name.to_str())
        .expect("tool name");
    let mut log = OpenOptions::new()
        .append(true)
        .open(env::var_os("LOG").expect("log path"))
        .expect("tool log");
    writeln!(log, "{tool}").expect("record invocation");
    if env::var_os("ALLOW_BUILD").is_none()
        || !matches!(tool, "python3" | "selected python" | "cmake")
    {
        return ExitCode::FAILURE;
    }
    if tool == "cmake" {
        for key in ["CL", "_CL_", "LINK", "_LINK_"] {
            assert!(env::var_os(key).is_none(), "inherited {key}");
        }
    }
    for arg in args {
        writeln!(log, "{arg}").expect("record argument");
    }
    ExitCode::SUCCESS
}
