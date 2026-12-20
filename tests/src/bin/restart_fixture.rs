//! Process roles isolated from libtest's output capture and worker threads.

#[path = "restart_fixture/engine.rs"]
mod engine;
#[path = "restart_fixture/output.rs"]
mod output;
#[path = "restart_fixture/writer.rs"]
mod writer;

use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

fn main() {
    let mut args = env::args_os().skip(1);
    let role = args.next().expect("fixture role");
    let path = PathBuf::from(args.next().expect("isolated fixture path"));
    if role == "engine" {
        engine::run(&path);
    } else {
        assert_eq!(role, "writer");
        writer::run(&path);
    }
}

fn send(message: &str) {
    let mut out = io::stdout().lock();
    writeln!(out, "{message}").expect("send response");
    out.flush().expect("release barrier");
}
