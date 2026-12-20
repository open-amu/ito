//! A stop request, cessation of writes, close and detach are separate barriers.

use std::{fs::File, io::Write, path::Path};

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

pub(super) struct Group {
    pub(super) output: String,
    handles: [Handle; 2],
    stop: Option<String>,
}

impl Group {
    pub(super) fn start(root: &Path, output: &str) -> Self {
        let handles = std::array::from_fn(|index| {
            let mut file = File::create_new(root.join(format!("child-{index}"))).expect("new file");
            file.try_lock().expect("exclusive writer");
            writeln!(file, "started").expect("write first block");
            Handle::Writing(file)
        });
        Self {
            output: output.to_owned(),
            handles,
            stop: None,
        }
    }

    pub(super) fn append(&mut self) {
        for handle in &mut self.handles {
            let Handle::Writing(file) = handle else {
                panic!("writer already stopped")
            };
            writeln!(file, "survived").expect("still writable");
        }
    }

    pub(super) fn stop(&mut self, id: &str) {
        assert!(self.stop.replace(id.to_owned()).is_none(), "duplicate stop");
    }

    pub(super) fn inspect(&self, id: &str) -> String {
        assert_eq!(self.stop.as_deref(), Some(id));
        format!("{} {}", self.handles[0].state(), self.handles[1].state())
    }

    pub(super) fn advance(&mut self, index: usize) {
        assert!(self.stop.is_some());
        self.handles[index].advance();
    }

    pub(super) fn retire(&mut self) {
        self.handles = [Handle::Detached, Handle::Detached];
    }

    pub(super) fn active(&self) -> bool {
        self.handles.iter().any(|h| !matches!(h, Handle::Detached))
    }
}
