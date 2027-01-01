//! Every lease and its deletion must use the same source as the initial
//! address request. A response never supplies an alternate router.

use super::*;

impl Gateway {
    pub(in crate::wan) fn bind_for(local: Ipv4Addr, router: Ipv4Addr, port: u16) -> Self {
        let socket = UdpSocket::bind((router, 5351)).expect("isolated gateway");
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .expect("deadline");
        Self {
            socket,
            local,
            port,
            external: if port == 48001 { 48002 } else { 48001 },
            lifetime: 7200,
            renewing: false,
            client: None,
        }
    }

    pub(in crate::wan) fn next_lease(&mut self) {
        self.client.take().expect("a previous lease");
    }

    pub(in crate::wan) fn query(&mut self, reply: bool) {
        let mut packet = [0; 3];
        let (size, source) = self.socket.recv_from(&mut packet).expect("address query");
        assert_eq!(size, 2);
        assert_eq!(&packet[..2], &[0, 0]);
        assert_eq!(source.ip(), self.local);
        assert_eq!(*self.client.get_or_insert(source), source);
        if reply {
            let answer = [0, 128, 0, 0, 0, 0, 0, 100, 12, 0, 0, 1];
            self.socket.send_to(&answer, source).expect("address reply");
        }
    }

    pub(in crate::wan) fn exchange(&mut self, protocol: u8, delete: bool, accepted: bool) {
        let mut request = [0; 13];
        let (size, source) = self
            .socket
            .recv_from(&mut request)
            .expect("mapping request");
        assert_eq!(size, 12);
        assert_eq!(source.ip(), self.local);
        assert_eq!(self.client, Some(source));
        assert_eq!(&request[..4], &[0, protocol, 0, 0]);
        assert_eq!(request[4..6], self.port.to_be_bytes());
        let proposed = if delete {
            0
        } else if self.renewing {
            self.external
        } else {
            self.port
        };
        let lifetime: u32 = if delete { 0 } else { 7200 };
        assert_eq!(request[6..8], proposed.to_be_bytes());
        assert_eq!(request[8..12], lifetime.to_be_bytes());
        let mut response = [0; 16];
        response[1] = 128 + protocol;
        response[3] = u8::from(!accepted);
        response[4..8].copy_from_slice(&100u32.to_be_bytes());
        response[8..10].copy_from_slice(&self.port.to_be_bytes());
        if !delete {
            response[10..12].copy_from_slice(&self.external.to_be_bytes());
            response[12..].copy_from_slice(&self.lifetime.to_be_bytes());
        }
        self.socket
            .send_to(&response, source)
            .expect("mapping response");
    }

    pub(in crate::wan) fn quiet(&self) {
        self.socket.set_nonblocking(true).expect("inspect queue");
        let received = self.socket.peek_from(&mut [0; 13]);
        self.socket.set_nonblocking(false).expect("restore timeout");
        assert_eq!(
            received.expect_err("unexpected gateway packet").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    pub(in crate::wan) fn closed(&self) {
        let _old = UdpSocket::bind(self.client.expect("observed client")).expect("client closed");
        self.quiet();
    }
}
