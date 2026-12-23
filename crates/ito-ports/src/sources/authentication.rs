//! Admission and cold verification must feed the same bytes to the vault.
//! One decoded value at a time suffices when reopening an ordered attachment.

use super::{
    MAX_SOURCE_BYTES, MAX_SOURCES, SourceBinding, SourceContext, SourceError, SourceKind,
    SourceList, endpoint,
};

impl SourceKind {
    fn code(self) -> u8 {
        match self {
            Self::Tracker => 1,
            Self::WebSeed => 2,
            Self::HttpSeed => 3,
            Self::ExplicitPeer => 4,
        }
    }
}

impl SourceBinding {
    /// Fixed-width owner prefix, shared by list tags and envelope metadata.
    pub fn authenticate(self, mut feed: impl FnMut(&[u8])) {
        feed(&self.profile.get().to_be_bytes());
        feed(&self.task.get().to_be_bytes());
        feed(&self.source.get().to_be_bytes());
    }
}

impl SourceContext {
    /// Associated data for one envelope. The vault additionally authenticates
    /// its own version and key reference.
    pub fn authenticate(self, mut feed: impl FnMut(&[u8])) {
        self.binding.authenticate(&mut feed);
        feed(&self.ordinal.to_be_bytes());
        feed(&self.count.to_be_bytes());
        feed(&[self.kind.code()]);
        feed(&self.tier.to_be_bytes());
        feed(&self.tag);
    }

    /// Reproduce a v1 tag segment with the immutable v1 source grammar.
    /// Call once per context in ordinal order. Slot one includes the header.
    pub fn authenticate_value(
        self,
        value: &str,
        mut feed: impl FnMut(&[u8]),
    ) -> Result<(), SourceError> {
        if value.len() > MAX_SOURCE_BYTES || usize::from(self.count) > MAX_SOURCES {
            return Err(SourceError::Limit);
        }
        if !(1..=self.count).contains(&self.ordinal)
            || !endpoint::v1::tier(self.kind, self.tier)
            || !endpoint::v1::valid(self.kind, value)
        {
            return Err(SourceError::Invalid);
        }
        if self.ordinal == 1 {
            header(u64::from(self.count), &mut feed);
        }
        entry(self.kind, self.tier, value, feed);
        Ok(())
    }
}

impl SourceList {
    /// Feed the exact versioned list to the host's keyed authenticator,
    /// without allocating another plaintext buffer. Integers are big endian.
    pub fn authenticate(&self, mut feed: impl FnMut(&[u8])) {
        header(self.entries().len() as u64, &mut feed);
        for item in self.entries() {
            entry(item.kind(), item.tier(), item.value(), &mut feed);
        }
    }
}

fn header(count: u64, mut feed: impl FnMut(&[u8])) {
    feed(b"ito.sources.v1");
    feed(&count.to_be_bytes());
}

fn entry(kind: SourceKind, tier: u16, value: &str, mut feed: impl FnMut(&[u8])) {
    feed(&[kind.code()]);
    feed(&tier.to_be_bytes());
    feed(&(value.len() as u64).to_be_bytes());
    feed(value.as_bytes());
}
