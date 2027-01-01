//! A descriptor that survives exec can keep the old listener alive after
//! the driver's own close. Compare the actual socket identities, not ports.

use super::{LOCAL, UdpSocket};
use std::{fs, io::ErrorKind, path::Path};

pub(super) fn exclusive(port: u16, seed: u32, observer: u32) {
    let endpoint = format!("{:08X}:{port:04X}", u32::from_ne_bytes(LOCAL.octets()));
    let check = |kind, inode| {
        assert!(owns(std::process::id(), inode), "missing parent {kind}");
        assert!(!owns(seed, inode), "seed inherited {kind}");
        assert!(!owns(observer, inode), "observer inherited {kind}");
    };
    let tcp = sockets("tcp", &endpoint);
    for (state, kind) in [(10, "TCP listener"), (1, "accepted TCP")] {
        let mut matching = tcp.iter().filter(|(s, _)| *s == state);
        let (_, inode) = matching.next().expect("active TCP socket");
        check(kind, *inode);
        assert!(matching.next().is_none(), "duplicate {kind}");
    }
    // A TCP listener can have a UDP companion even with uTP disabled.
    // Establish actual absence by taking the port if the table is empty.
    let udp = sockets("udp", &endpoint);
    if udp.is_empty() {
        let _available = UdpSocket::bind((LOCAL, port)).expect("no hidden UDP binding");
    }
    for (_, inode) in udp {
        check("UDP socket", inode);
    }
}

fn sockets(table: &str, endpoint: &str) -> Vec<(u8, u64)> {
    fs::read_to_string(format!("/proc/net/{table}"))
        .expect("socket table")
        .lines()
        .skip(1)
        .filter_map(|row| {
            let mut fields = row.split_ascii_whitespace();
            if fields.nth(1).expect("local endpoint") != endpoint {
                return None;
            }
            let state = u8::from_str_radix(fields.nth(1).expect("state"), 16).expect("TCP state");
            let inode = fields.nth(5).expect("inode").parse().expect("socket ID");
            Some((state, inode))
        })
        .collect()
}

fn owns(pid: u32, inode: u64) -> bool {
    let socket = format!("socket:[{inode}]");
    fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("descriptor table")
        .any(|fd| match fs::read_link(fd.expect("descriptor").path()) {
            Ok(target) => target == Path::new(&socket),
            // Unrelated descriptors may disappear during enumeration.
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(_) => panic!("descriptor lookup failed"),
        })
}
