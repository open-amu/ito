//! A stop request, cessation of writes, close and detach are separate barriers.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write,
    path::Path,
};

use ito_contracts::fake;
use ito_domain::OutputId;

/// Each child owns one file until close, even after writing has stopped.
/// A process exit releases the same handle without confirming detachment.
enum Handle {
    Writing(File),
    Stopped(File),
    Closed,
    Detached,
}

impl Handle {
    fn state(&self) -> &'static str {
        match self {
            Self::Writing(_) => "writing",
            Self::Stopped(_) => "stopped",
            Self::Closed => "closed",
            Self::Detached => "detached",
        }
    }

    fn advance(&mut self) {
        *self = match std::mem::replace(self, Self::Closed) {
            Self::Writing(file) => Self::Stopped(file),
            Self::Stopped(file) => {
                drop(file);
                Self::Closed
            }
            Self::Closed => Self::Detached,
            Self::Detached => panic!("already detached"),
        }
    }
}

/// One writer group owns exactly two children. A stop request starts the
/// drain, and only close or group teardown releases each remaining file.
pub(super) struct Group {
    pub(super) binding: u64,
    pub(super) output: OutputId,
    pub(super) paused: bool,
    handles: [Handle; 2],
    controls: HashMap<String, String>,
    stopping: bool,
}

impl Group {
    pub(super) fn start(root: &Path, output: OutputId, binding: u64) -> Self {
        let handles = std::array::from_fn(|index| {
            let path = fake::child_path(root, output, index);
            fs::create_dir_all(path.parent().expect("output directory")).expect("create output");
            // Reacquiring a released output must preserve the previous data.
            let mut file = File::options()
                .create(true)
                .append(true)
                // Windows requires read or write access to acquire a lock.
                .read(cfg!(windows))
                .open(path)
                .expect("open child");
            #[cfg(not(windows))]
            file.try_lock().expect("exclusive writer");
            // Keep the same probe conflict without locking the data that
            // the independent reader checks while this writer stays open.
            #[cfg(windows)]
            ito_winfs_sys::handles::lock(&file, 1 << 62, true).expect("exclusive writer");
            writeln!(file, "started").expect("write first block");
            Handle::Writing(file)
        });
        Self {
            binding,
            output,
            paused: false,
            handles,
            controls: HashMap::new(),
            stopping: false,
        }
    }

    pub(super) fn append(&mut self) -> &'static str {
        if self.paused {
            return "paused";
        }
        for handle in &mut self.handles {
            let Handle::Writing(file) = handle else {
                panic!("writer already stopped")
            };
            writeln!(file, "survived").expect("still writable");
        }
        "ok"
    }

    pub(super) fn control(&mut self, kind: &str, id: &str) {
        assert!(self.active() && !self.stopping, "control after stop");
        assert!(
            self.controls
                .insert(id.to_owned(), kind.to_owned())
                .is_none(),
            "duplicate control"
        );
        match kind {
            "stop" => self.stopping = true,
            "pause" => self.paused = true,
            "resume" => self.paused = false,
            _ => panic!("unrecognized control"),
        }
    }

    pub(super) fn inspect(&self, kind: &str, id: &str) -> String {
        if self.controls.get(id).map(String::as_str) != Some(kind) {
            return "unknown".into();
        }
        if kind == "stop" {
            format!("{} {}", self.handles[0].state(), self.handles[1].state())
        } else {
            "applied".into()
        }
    }

    pub(super) fn advance(&mut self, index: usize) {
        assert!(self.stopping);
        self.handles[index].advance();
    }

    pub(super) fn retire(&mut self) {
        self.handles = [Handle::Detached, Handle::Detached];
    }

    pub(super) fn active(&self) -> bool {
        self.handles.iter().any(|h| !matches!(h, Handle::Detached))
    }
}
