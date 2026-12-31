//! Read one bounded Darwin route dump without opening sockets. A partial
//! reply must never turn an ordinary network into a default route.

mod message;
#[cfg(test)]
mod tests;

use crate::{MAX_BYTES, MAX_RECORDS, NetworkSurvey};
use std::{io, io::ErrorKind::InvalidData, ptr};

pub(super) fn routes(survey: &mut NetworkSurvey) -> io::Result<()> {
    sample(survey, dump)
}

fn dump(output: Option<&mut [u8]>) -> io::Result<usize> {
    let mut name = [
        libc::CTL_NET,
        libc::PF_ROUTE,
        0,
        libc::AF_UNSPEC,
        libc::NET_RT_DUMP,
        0,
    ];
    let (data, mut length) = output.map_or((ptr::null_mut(), 0), |bytes| {
        (bytes.as_mut_ptr().cast(), bytes.len())
    });
    // SAFETY: name and length are local writable values. The caller's
    // exclusive slice spans length bytes, or null requests the size only.
    // sysctl retains no pointers. A null newp makes this a read-only call.
    #[expect(unsafe_code, reason = "Darwin exposes NET_RT_DUMP through sysctl")]
    let status = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as libc::c_uint,
            data,
            &mut length,
            ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(length)
}

fn sample(
    survey: &mut NetworkSurvey,
    mut query: impl FnMut(Option<&mut [u8]>) -> io::Result<usize>,
) -> io::Result<()> {
    let mut retried = false;
    let bytes = loop {
        let size = query(None)?;
        if size > MAX_BYTES {
            return Err(InvalidData.into());
        }
        if size == 0 {
            return Ok(());
        }
        let mut buffer = vec![0; size];
        match query(Some(&mut buffer)) {
            // An intervening update can outgrow the estimate. Drop even
            // a complete-looking prefix before taking a new measurement.
            Err(e) if !retried && e.raw_os_error() == Some(libc::ENOMEM) => retried = true,
            Err(e) => return Err(e),
            Ok(used) if used <= size => {
                buffer.truncate(used);
                break buffer;
            }
            Ok(_) => return Err(InvalidData.into()),
        }
    };
    let mut remaining = bytes.as_slice();
    let mut defaults = Vec::new();
    for _ in 0..MAX_RECORDS {
        if remaining.is_empty() {
            break;
        }
        if let Some(route) = message::take(&mut remaining)? {
            defaults.push(route);
        }
    }
    if !remaining.is_empty() || defaults.len() > MAX_RECORDS - survey.routes().len() {
        return Err(InvalidData.into());
    }
    for (index, gateway) in defaults {
        survey.route(index, gateway)?;
    }
    Ok(())
}
