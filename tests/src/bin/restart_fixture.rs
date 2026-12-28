//! Process roles isolated from libtest's output capture and worker threads.

#[path = "restart_fixture/engine.rs"]
mod engine;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "restart_fixture/managed.rs"]
mod managed;
#[path = "restart_fixture/motion.rs"]
mod motion;
#[path = "restart_fixture/network.rs"]
mod network;
#[path = "restart_fixture/network_send.rs"]
mod network_send;
#[path = "restart_fixture/output.rs"]
mod output;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "restart_fixture/sources.rs"]
mod sources;
#[path = "restart_fixture/stop_pages.rs"]
mod stop_pages;
#[cfg(all(
    not(feature = "native"),
    any(target_os = "linux", target_os = "macos", windows)
))]
#[path = "restart_fixture/without_driver.rs"]
mod without_driver;
#[path = "restart_fixture/writer.rs"]
mod writer;

use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

fn main() {
    run();
    #[cfg(windows)]
    send(ito_contracts::crash::NORMAL_EXIT);
}

fn run() {
    let mut args = env::args_os().skip(1);
    let role = args.next().expect("fixture role");
    let path = PathBuf::from(args.next().expect("isolated fixture path"));
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if role == "managed-writer" {
        return managed::run(&path);
    }
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if role == "source-admission" {
        return sources::run(&path);
    }
    #[cfg(all(
        not(feature = "native"),
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if role == "without-driver" {
        return without_driver::run(&path);
    }
    if role == "motion" {
        return motion::run(&path);
    }
    if role == "network" {
        return network::run(&path);
    }
    if role == "network-send" {
        return network_send::run(&path);
    }
    if role == "network-apply" {
        return network::apply(&path, network::Hold::Preparation);
    }
    if role == "network-activate" {
        return network::apply(&path, network::Hold::Activation);
    }
    if role == "network-shared" {
        return network::apply(&path, network::Hold::SharedActivation);
    }
    if role == "stop-pages" {
        return stop_pages::run(&path);
    }
    if role == "engine"
        || role == "ready"
        || role == "managed-engine"
        || role == "boundary-engine"
        || role == "historical-engine"
    {
        engine::run(&path, &role);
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
