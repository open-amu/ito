//! Check every branch with a fixed stack before exposing the first value.
//! Unknown fields still consume the same byte, depth and token budgets.

use super::{
    BencodeError::{self, Invalid, Limit},
    token::Token,
};

// libtorrent checks depth before reading each token, including a closing 'e'.
const DEPTH: usize = 99;
const TOKENS: usize = 3_000_000;

#[derive(Clone, Copy)]
enum Frame<'a> {
    List,
    Key(Option<&'a [u8]>),
    Value(&'a [u8]),
}

pub(super) fn validate(mut input: &[u8]) -> Result<(), BencodeError> {
    if input.len() > include!("../../../../limits/bt_metainfo_bytes.inc") {
        return Err(Limit);
    }
    let mut stack = [Frame::List; DEPTH];
    let mut depth = 0;
    for _ in 0..TOKENS {
        let token = Token::take(&mut input)?;
        if let Some(frame) = stack[..depth].last_mut() {
            match (*frame, &token) {
                (Frame::Key(previous), Token::Bytes(key)) => {
                    if previous.is_some_and(|old| old >= *key) {
                        return Err(Invalid);
                    }
                    *frame = Frame::Value(key);
                    continue;
                }
                (Frame::Key(_), Token::End) | (Frame::List, _) => {}
                (Frame::Key(_), _) | (Frame::Value(_), Token::End) => return Err(Invalid),
                (Frame::Value(key), _) => *frame = Frame::Key(Some(key)),
            }
        }
        match token {
            Token::Dictionary => {
                *stack.get_mut(depth).ok_or(Limit)? = Frame::Key(None);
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
