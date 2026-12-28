//! Bound every frame and verify the exact piece and offset on each transfer.
//! Partial reads never lose their position across the cancellation poll.

use super::{
    PREFIX_PIECES, Role, State,
    layout::{COUNT, HASH, SITE_HASH, SIZE},
};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::TcpStream,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

struct Wire<'a> {
    socket: TcpStream,
    state: &'a State,
    deadline: Instant,
}

impl Wire<'_> {
    fn take(&mut self, mut data: &mut [u8]) -> io::Result<bool> {
        while !data.is_empty() {
            if self.state.retire.load(Ordering::Acquire) {
                return Ok(false);
            }
            assert!(Instant::now() < self.deadline, "wire read timeout");
            match self.socket.read(data) {
                Ok(0) => return Ok(false),
                Ok(n) => data = &mut data[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                    ) => {}
                Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    fn send(&mut self, body: &[u8]) -> io::Result<()> {
        self.socket.write_all(
            &u32::try_from(body.len())
                .expect("frame budget")
                .to_be_bytes(),
        )?;
        self.socket.write_all(body)
    }

    fn handshake(&mut self, role: &Role) -> io::Result<()> {
        let mut buffer = [0u8; 68];
        assert!(self.take(&mut buffer)?, "missing handshake");
        assert_eq!(&buffer[..20], b"\x13BitTorrent protocol");
        let expected = if matches!(role, Role::Site) {
            SITE_HASH
        } else {
            HASH
        };
        assert_eq!(&buffer[28..48], expected);
        assert!(
            self.state
                .peer_id
                .set(buffer[48..].try_into().expect("20-byte peer"))
                .is_ok()
        );
        let extended = buffer[25] & 16 != 0;
        buffer[20..28].fill(0);
        if matches!(role, Role::Introduce6(_)) {
            assert!(extended, "expected BEP 10 negotiation");
            buffer[25] = 16;
        }
        buffer[48..].copy_from_slice(match role {
            Role::Supply(_) | Role::Site | Role::Resume(_) => b"-ITEST0-abcdefghijkl",
            Role::Receive => b"-ITEST0-mnopqrstuvwx",
            Role::Introduce6(_) => b"-ITEST0-pex-only-001",
        });
        self.socket.write_all(&buffer)?;
        match role {
            Role::Supply(count) => {
                let bits = u16::MAX << (COUNT - count);
                let [first, last] = bits.to_be_bytes();
                self.send(&[5, first, last])?;
                self.send(&[1])
            }
            Role::Site | Role::Resume(_) => {
                self.send(&[5, 255, 255])?;
                self.send(&[1])
            }
            Role::Receive => self.send(&[2]),
            Role::Introduce6(_) => {
                self.send(&[5, 0, 0])?;
                self.send(b"\x14\0d1:md6:ut_pexi9eee")
            }
        }
    }

    // This fixture has no pieces. Disclose the seed only after receiving
    // the writer's own BEP 10 extension number, never our local number.
    fn introduce6(&mut self, handshake: &[u8], port: u16) -> io::Result<()> {
        let key = b"6:ut_pexi";
        let start = handshake
            .windows(key.len())
            .position(|item| item == key)
            .expect("PEX was not negotiated")
            + key.len();
        let digits = handshake[start..]
            .split(|&v| v == b'e')
            .next()
            .expect("extension");
        let message: u8 = str::from_utf8(digits)
            .expect("integer")
            .parse()
            .expect("one byte");
        assert_ne!(message, 0);
        let mut frame = vec![20, message];
        frame.extend(b"d6:added618:");
        frame.extend(super::NEAR6.octets());
        frame.extend(port.to_be_bytes());
        frame.extend(b"8:added6.f1:\0e");
        self.send(&frame)
    }

    fn serve(&mut self, request: &[u8], count: usize) -> io::Result<()> {
        assert_eq!(request.len(), 13);
        let index = field(&request[1..5]);
        let begin = field(&request[5..9]);
        let length = field(&request[9..13]);
        assert!(index < count && length != 0 && begin + length <= SIZE);
        let mut response = request[..9].to_vec();
        response[0] = 7;
        response.resize(9 + length, b'A' + u8::try_from(index).expect("piece"));
        self.send(&response)?;
        self.state.bytes.fetch_add(length, Ordering::Release);
        Ok(())
    }

    fn verify(&self, body: &[u8], piece: usize) {
        assert!(piece < COUNT);
        assert_eq!(body.len(), SIZE + 9);
        assert_eq!(field(&body[1..5]), piece);
        assert_eq!(field(&body[5..9]), 0);
        let byte = b'A' + u8::try_from(piece).expect("piece");
        assert!(
            body[9..].iter().all(|&actual| actual == byte),
            "wrong upload bytes"
        );
        self.state.bytes.fetch_add(SIZE, Ordering::Release);
    }
}

fn field(bytes: &[u8]) -> usize {
    u32::from_be_bytes(bytes.try_into().expect("wire integer")) as usize
}

pub(super) fn run(
    socket: TcpStream,
    role: Role,
    state: &State,
    deadline: Instant,
) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_millis(150)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    socket.set_nodelay(true)?;
    let mut wire = Wire {
        socket,
        state,
        deadline,
    };
    wire.handshake(&role)?;
    let mut header = [0u8; 4];
    let mut next = 0usize;
    let mut choked = true;
    let mut outstanding = false;
    let mut frames = Vec::new();
    while wire.take(&mut header)? {
        let length = field(&header);
        if length == 0 {
            continue;
        }
        assert!(length <= SIZE + 9);
        let mut body = vec![0; length];
        if !wire.take(&mut body)? {
            break;
        }
        match (&role, body[0]) {
            (Role::Resume(gate), 6 | 8) => {
                assert_eq!(body.len(), 13);
                let index = field(&body[1..5]);
                assert!((PREFIX_PIECES..COUNT).contains(&index));
                assert_eq!((field(&body[5..9]), field(&body[9..13])), (0, SIZE));
                assert!(frames.len() < 4 * COUNT);
                if frames.is_empty()
                    && let Some((requested, release)) = gate
                {
                    assert_eq!(body[0], 6);
                    requested.send(index).expect("publish request");
                    release
                        .recv_timeout(Duration::from_secs(15))
                        .expect("release");
                }
                frames.push((body[0], index));
                if body[0] == 6 {
                    wire.serve(&body, COUNT)?;
                    frames.push((7, index));
                }
            }
            (Role::Supply(count), 6) => wire.serve(&body, *count)?,
            (Role::Site, 6) => wire.serve(&body, COUNT)?,
            (Role::Introduce6(port), 20) if body.get(1) == Some(&0) => {
                wire.introduce6(&body[2..], *port)?;
            }
            (Role::Introduce6(_), 6 | 7) => panic!("the PEX peer has no payload"),
            (Role::Receive, 0) => {
                choked = true;
                outstanding = false;
            }
            (Role::Receive, 1) => choked = false,
            (Role::Receive, 7) => {
                wire.verify(&body, next);
                next += 1;
                outstanding = false;
            }
            _ => {}
        }
        if !choked && !outstanding && next < COUNT {
            let mut request = vec![6];
            for value in [next, 0, SIZE] {
                request.extend_from_slice(&u32::try_from(value).expect("request").to_be_bytes());
            }
            wire.send(&request)?;
            outstanding = true;
        }
    }
    if matches!(role, Role::Resume(_)) {
        // Check after the last send to keep the timing of late replies intact.
        // Each piece is exactly one block. A cancel permits one replacement.
        let mut last = [0; COUNT];
        let mut repeated = 0;
        for &(kind, index) in &frames {
            match (last[index], kind) {
                (0, 6) | (6, 7) | (7, 8) => {}
                (8, 6) => repeated += 1,
                _ => panic!("unpaired block on resume {frames:?}"),
            }
            last[index] = kind;
        }
        assert!(last[PREFIX_PIECES..].iter().all(|v| matches!(v, 7 | 8)));
        state.repeated.set(repeated).expect("single connection");
    }
    Ok(())
}
