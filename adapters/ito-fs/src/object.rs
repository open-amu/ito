//! Compare the full object number on a pinned volume. Durable records have
//! their own platform-specific encoding and never include the mount number.

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Object {
    device: u64,
    inode: u128,
}

impl Object {
    pub(super) fn new(device: u64, inode: u128) -> Self {
        Self { device, inode }
    }

    pub(super) fn device(self) -> u64 {
        self.device
    }

    pub(super) fn inode(self) -> u128 {
        self.inode
    }
}
