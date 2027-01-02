//! Check every branch with a fixed stack before exposing the first value.
//! Unknown fields still consume the same byte, depth and token budgets.

use super::{
    BencodeError::{self, Invalid, Limit},
    token::Token,
};

// libtorrent checks depth before reading each token, including a closing 'e'.
const DEPTH: usize = 99;
pub(crate) const TOKENS: usize = include!("../../../../limits/bt_bencode_tokens.inc");

#[derive(Clone, Copy)]
enum Frame {
    List,
    Key(usize),
    Value(usize),
}

pub(super) fn validate(mut input: &[u8]) -> Result<(), BencodeError> {
    if input.len() > include!("../../../../limits/bt_metainfo_bytes.inc") {
        return Err(Limit);
    }
    let mut stack = [Frame::List; DEPTH];
    // Keep only borrowed keys for dictionaries still being scanned.
    // No sorting is needed for ordinary dictionaries. Disorder must not
    // hide a second occurrence past an intervening entry or subtree.
    let mut keys = Vec::new();
    let mut depth = 0;
    for _ in 0..TOKENS {
        let token = Token::take(&mut input)?;
        if let Some(frame) = stack[..depth].last_mut() {
            match (*frame, &token) {
                (Frame::Key(first), Token::Bytes(key)) => {
                    keys.push(*key);
                    *frame = Frame::Value(first);
                    continue;
                }
                (Frame::Key(first), Token::End) => {
                    let members = &mut keys[first..];
                    if !members.is_sorted() {
                        members.sort_unstable();
                    }
                    if members.windows(2).any(|pair| pair[0] == pair[1]) {
                        return Err(Invalid);
                    }
                    keys.truncate(first);
                }
                (Frame::List, _) => {}
                (Frame::Key(_), _) | (Frame::Value(_), Token::End) => return Err(Invalid),
                (Frame::Value(first), _) => *frame = Frame::Key(first),
            }
        }
        match token {
            Token::Dictionary => {
                *stack.get_mut(depth).ok_or(Limit)? = Frame::Key(keys.len());
                depth += 1;
            }
            Token::List => {
                *stack.get_mut(depth).ok_or(Limit)? = Frame::List;
                depth += 1;
            }
            Token::End => depth = depth.checked_sub(1).ok_or(Invalid)?,
            Token::Bytes(_) | Token::Integer(_) => {}
        }
        if depth == 0 {
            return if input.is_empty() {
                Ok(())
            } else {
                Err(Invalid)
            };
        }
    }
    Err(Limit)
}

// Already validated. Skip a subtree with a counter rather than allocating
// another dictionary stack for each element of a large list.
pub(super) fn next<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let start = *input;
    let mut depth = 0_usize;
    loop {
        match Token::take(input).ok()? {
            Token::Dictionary | Token::List => depth += 1,
            Token::End => depth = depth.checked_sub(1)?,
            Token::Bytes(_) | Token::Integer(_) => {}
        }
        if depth == 0 {
            return Some(&start[..start.len() - input.len()]);
        }
    }
}
