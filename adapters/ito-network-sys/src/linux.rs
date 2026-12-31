//! Linux exposes the IPv4 main table and IPv6 routes separately. Keep
//! equal defaults, including on-link entries, for the caller to resolve.

use crate::{MAX_BYTES, MAX_RECORDS, NetworkSurvey};
use std::{
    io::{self, ErrorKind::InvalidData, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

#[cfg(test)]
mod tests;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn routes(survey: &mut NetworkSurvey) -> io::Result<()> {
    use std::fs::File;

    for (path, ipv6) in [("/proc/net/route", false), ("/proc/net/ipv6_route", true)] {
        match File::open(path) {
            Ok(file) => collect(survey, file, ipv6, crate::unix::index)?,
            // A kernel can omit the table for a disabled family. Missing
            // routes convey no gateway authority.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn collect(
    survey: &mut NetworkSurvey,
    reader: impl Read,
    ipv6: bool,
    index: fn(&[u8]) -> io::Result<u32>,
) -> io::Result<()> {
    let mut data = Vec::new();
    reader.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_BYTES || (!data.is_empty() && data.last() != Some(&b'\n')) {
        return Err(InvalidData.into());
    }
    let mut rows = data.split(|b| *b == b'\n').filter(|r| !r.is_empty());
    if !ipv6
        && !rows
            .next()
            .is_some_and(|header| header.starts_with(b"Iface"))
    {
        return Err(InvalidData.into());
    }
    for (offset, line) in rows.enumerate() {
        if offset >= MAX_RECORDS {
            return Err(InvalidData.into());
        }
        let mut fields = line
            .split(u8::is_ascii_whitespace)
            .filter(|f| !f.is_empty());
        if ipv6 {
            let row = columns::<10>(&mut fields)?;
            if row[1] == b"00"
                && row[3] == b"00"
                && live(row[8])?
                && address6(row[0])?.is_unspecified()
                && address6(row[2])?.is_unspecified()
            {
                survey.route(index(row[9])?, IpAddr::V6(address6(row[4])?))?;
            }
        } else {
            let row = columns::<11>(&mut fields)?;
            if row[1] == b"00000000" && row[7] == b"00000000" && live(row[3])? {
                // The kernel prints network bytes as a native-endian integer.
                let gateway = Ipv4Addr::from(number(row[2])?.to_ne_bytes());
                survey.route(index(row[0])?, IpAddr::V4(gateway))?;
            }
        }
    }
    Ok(())
}

fn columns<'a, const N: usize>(
    fields: &mut impl Iterator<Item = &'a [u8]>,
) -> io::Result<[&'a [u8]; N]> {
    let mut result = [&[][..]; N];
    for item in &mut result {
        *item = fields.next().ok_or(InvalidData)?;
    }
    if fields.next().is_some() {
        return Err(InvalidData.into());
    }
    Ok(result)
}

fn live(flags: &[u8]) -> io::Result<bool> {
    const UP: u32 = 1;
    const REJECT: u32 = 0x200;
    Ok(number(flags)? & (UP | REJECT) == UP)
}

fn number(bytes: &[u8]) -> io::Result<u32> {
    u32::from_str_radix(std::str::from_utf8(bytes).map_err(|_| InvalidData)?, 16)
        .map_err(|_| InvalidData.into())
}

fn address6(bytes: &[u8]) -> io::Result<Ipv6Addr> {
    if bytes.len() != 32 {
        return Err(InvalidData.into());
    }
    u128::from_str_radix(std::str::from_utf8(bytes).map_err(|_| InvalidData)?, 16)
        .map(Ipv6Addr::from)
        .map_err(|_| InvalidData.into())
}
