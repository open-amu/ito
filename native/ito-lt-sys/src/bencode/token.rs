//! Consume opaque strings in one step. Delimiters inside a digest must
//! never be mistaken for dictionary keys or an early end of the envelope.

use super::BencodeError::{self, Invalid};

pub(super) enum Token<'a> {
    Dictionary,
    List,
    End,
    Bytes(&'a [u8]),
    Integer(i64),
}

impl<'a> Token<'a> {
    pub(super) fn take(input: &mut &'a [u8]) -> Result<Self, BencodeError> {
        let (&tag, rest) = input.split_first().ok_or(Invalid)?;
        if tag.is_ascii_digit() {
            let length = usize::try_from(decimal(input, b':')?).map_err(|_| Invalid)?;
            let (bytes, tail) = input.split_at_checked(length).ok_or(Invalid)?;
            *input = tail;
            return Ok(Self::Bytes(bytes));
        }
        *input = rest;
        match tag {
            b'd' => Ok(Self::Dictionary),
            b'l' => Ok(Self::List),
            b'e' => Ok(Self::End),
            b'i' => {
                let negative = rest.starts_with(b"-");
                if negative {
                    *input = &rest[1..];
                }
                let value = decimal(input, b'e')?;
                if negative && value == 0 {
                    return Err(Invalid);
                }
                Ok(Self::Integer(if negative { -value } else { value }))
            }
            _ => Err(Invalid),
        }
    }
}

// The pinned reader accumulates the magnitude before applying the sign.
// Overflow must not become zero at the other side of the ABI.
fn decimal(input: &mut &[u8], end: u8) -> Result<i64, BencodeError> {
    let mut value = 0_i64;
    for (index, &byte) in input.iter().enumerate() {
        if byte == end && index > 0 {
            *input = &input[index + 1..];
            return Ok(value);
        }
        if !byte.is_ascii_digit() || (index > 0 && value == 0) {
            return Err(Invalid);
        }
        value = value
            .checked_mul(10)
            .and_then(|n| n.checked_add(i64::from(byte - b'0')))
            .ok_or(Invalid)?;
    }
    Err(Invalid)
}
