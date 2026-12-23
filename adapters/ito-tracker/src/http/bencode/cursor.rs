//! One streaming pass with a token budget and a hard nesting bound.
//! Binary strings are borrowed. Never scan separators inside them.

use super::{Result, TrackerError};
use std::collections::BTreeSet;

const MAX_DEPTH: usize = 16;
const MAX_TOKENS: usize = 4096;

pub(super) struct Cursor<'a> {
    data: &'a [u8],
    remaining: usize,
}

impl<'a> Cursor<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            remaining: MAX_TOKENS,
        }
    }

    pub(super) fn is_list(&self) -> bool {
        self.data.starts_with(b"l")
    }

    pub(super) fn is_integer(&self) -> bool {
        self.data.starts_with(b"i")
    }

    pub(super) fn is_bytes(&self) -> bool {
        self.data.first().is_some_and(u8::is_ascii_digit)
    }

    pub(super) fn done(&self) -> bool {
        self.data.is_empty()
    }

    fn take(&mut self) -> Result<()> {
        self.remaining = self.remaining.checked_sub(1).ok_or(TrackerError::Limit)?;
        Ok(())
    }

    fn digits(&mut self, delimiter: u8) -> Result<&'a str> {
        let end = self
            .data
            .iter()
            .position(|b| *b == delimiter)
            .ok_or(TrackerError::Malformed)?;
        let (digits, tail) = self.data.split_at(end);
        if digits.is_empty()
            || (digits.len() > 1 && digits[0] == b'0')
            || !digits.iter().all(u8::is_ascii_digit)
        {
            return Err(TrackerError::Malformed);
        }
        self.data = &tail[1..];
        str::from_utf8(digits).map_err(|_| TrackerError::Malformed)
    }

    pub(super) fn bytes(&mut self) -> Result<&'a [u8]> {
        self.take()?;
        let count = self
            .digits(b':')?
            .parse()
            .map_err(|_| TrackerError::Malformed)?;
        let (data, tail) = self
            .data
            .split_at_checked(count)
            .ok_or(TrackerError::Malformed)?;
        self.data = tail;
        Ok(data)
    }

    // Bencode integers have no fixed width. Validate their syntax before
    // each field applies its own range. Negative values have no unsigned form.
    pub(super) fn unsigned_digits(&mut self) -> Result<Option<&'a str>> {
        self.take()?;
        self.data = self
            .data
            .strip_prefix(b"i")
            .ok_or(TrackerError::Malformed)?;
        let negative = self.data.starts_with(b"-");
        if negative {
            self.data = &self.data[1..];
        }
        let digits = self.digits(b'e')?;
        if negative && digits == "0" {
            return Err(TrackerError::Malformed);
        }
        Ok((!negative).then_some(digits))
    }

    fn container(
        &mut self,
        depth: usize,
        tag: u8,
        mut visit: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(TrackerError::Limit);
        }
        self.take()?;
        self.data = self
            .data
            .strip_prefix(&[tag])
            .ok_or(TrackerError::Malformed)?;
        while !self.data.starts_with(b"e") {
            visit(self)?;
        }
        self.data = &self.data[1..];
        self.take()
    }

    pub(super) fn list(
        &mut self,
        depth: usize,
        visit: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.container(depth, b'l', visit)
    }

    pub(super) fn dictionary(
        &mut self,
        depth: usize,
        mut visit: impl FnMut(&'a [u8], &mut Self) -> Result<()>,
    ) -> Result<()> {
        let mut keys = BTreeSet::new();
        self.container(depth, b'd', |value| {
            let key = value.bytes()?;
            if !keys.insert(key) {
                return Err(TrackerError::Malformed);
            }
            visit(key, value)
        })
    }

    pub(super) fn skip(&mut self, depth: usize) -> Result<()> {
        let next = depth.checked_add(1).ok_or(TrackerError::Limit)?;
        match self.data.first() {
            Some(b'd') => self.dictionary(depth, |_, value| value.skip(next)),
            Some(b'l') => self.list(depth, |value| value.skip(next)),
            Some(b'i') => self.unsigned_digits().map(drop),
            _ => self.bytes().map(drop),
        }
    }
}
