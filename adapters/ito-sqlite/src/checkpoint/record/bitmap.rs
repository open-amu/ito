//! Bits are numbered from the low end of each byte. Unused high bits
//! must remain zero so that every checkpoint has a unique encoding.

use crate::{Result, StoreError};
use ito_ports::checkpoint::MAX_PIECES;

pub(super) fn encode(verified: &[bool]) -> Vec<u8> {
    verified
        .chunks(8)
        .map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .fold(0, |byte, (bit, value)| byte | (u8::from(*value) << bit))
        })
        .collect()
}

pub(super) fn decode(count: usize, bytes: &[u8]) -> Result<Vec<bool>> {
    if !(1..=MAX_PIECES).contains(&count)
        || bytes.len() != count.div_ceil(8)
        || (!count.is_multiple_of(8) && bytes[count / 8] >> (count % 8) != 0)
    {
        return Err(StoreError::Corrupt);
    }
    Ok((0..count)
        .map(|index| bytes[index / 8] & (1 << (index % 8)) != 0)
        .collect())
}
