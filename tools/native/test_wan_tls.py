"""One TLS connection may repeat its ClientHello, never change its tracker name."""

from pathlib import Path
import socket
import ssl
import unittest
from unittest.mock import MagicMock, patch

import wan_tls


class TrackerHandshakeTests(unittest.TestCase):
    def test_a_private_listener_advertises_exactly_its_bound_port_and_gets_no_candidates(self):
        digest = bytes.fromhex("3f04505adca01d654febeae2a46dffc4cf1ab325")

        def answer(ports: bytes) -> bytes:
            wire = MagicMock()
            wire.recv.return_value = (
                b"GET /announce?passkey=synthetic%2Fsealed&fixture=12345&info_hash="
                + b"".join(b"%%%02X" % byte for byte in digest)
                + b"&peer_id=test" + ports + b"&uploaded=0&event=started HTTP/1.1\r\n"
                + b"Host: tracker.invalid:4443\r\n\r\n"
            )
            wan_tls.answer(wire, 4443, 4444, "private_listener")
            return wire.sendall.call_args.args[0].split(b"\r\n\r\n", 1)[1]

        self.assertEqual(answer(b"&port=12345"), b"d8:intervali1800e5:peers0:e")
        for ports in (b"", b"&port=0", b"&port=12344", b"&port=12345&port=12345"):
            with self.subTest(ports=ports), self.assertRaisesRegex(ValueError, "listener port"):
                answer(ports)

    def test_a_private_reconnect_gets_one_candidate_and_a_long_minimum(self):
        digest = bytes.fromhex("3f04505adca01d654febeae2a46dffc4cf1ab325")
        wire = MagicMock()
        wire.recv.return_value = (
            b"GET /announce?passkey=synthetic%2Fsealed&fixture=12345&info_hash="
            + b"".join(b"%%%02X" % byte for byte in digest)
            + b"&peer_id=test&event=started HTTP/1.1\r\nHost: tracker.invalid:4443\r\n\r\n"
        )
        wan_tls.answer(wire, 4443, 4444, "private_reconnect")
        body = wire.sendall.call_args.args[0].split(b"\r\n\r\n", 1)[1]
        candidate = socket.inet_aton(wan_tls.ADDRESS) + (12345).to_bytes(2, "big")
        self.assertEqual(body, b"d8:intervali1800e12:min intervali1800e5:peers6:" + candidate + b"e")

    def serve(self, names, *, protocol="TLSv1.3", refused=False):
        with (patch.object(ssl, "SSLContext") as context, patch.object(wan_tls, "answer") as answer):
            origin = MagicMock()
            origin.accept.return_value = (MagicMock(), None)
            server = context.return_value
            wire = server.wrap_socket.return_value.__enter__.return_value
            wire.version.return_value = None if refused else protocol
            wire.selected_alpn_protocol.return_value = "http/1.1"

            def handshake():
                for name in names:
                    server.sni_callback(wire, name, server)
                if refused:
                    raise ssl.SSLError("certificate refused")

            wire.do_handshake.side_effect = handshake
            try:
                wan_tls.serve(Path("fixture"), origin, MagicMock(), "unknown_ca" if refused else "trusted")
            except ValueError:
                answer.assert_not_called()
                raise
            origin.accept.assert_called_once_with()
            self.assertEqual(answer.call_count, 0 if refused else 1)

    def test_a_second_client_hello_on_the_same_connection_keeps_the_original_authority(self):
        for count in (1, 2):
            for refused in (False, True):
                with self.subTest(count=count, refused=refused):
                    self.serve([wan_tls.ORIGIN] * count, refused=refused)

    def test_a_missing_changed_or_third_name_is_rejected_before_reading_the_request(self):
        name = wan_tls.ORIGIN
        for names in ([], [None], ["other.invalid"], [name, None], [None, name],
                      [name, "other.invalid"], ["other.invalid", name], [name] * 3):
            for refused in (False, True):
                with (self.subTest(names=names, refused=refused),
                      self.assertRaisesRegex(ValueError, "TLS server name")):
                    self.serve(names, refused=refused)

    def test_an_accepted_tls12_connection_has_only_one_client_hello(self):
        self.serve([wan_tls.ORIGIN], protocol="TLSv1.2")
        with self.assertRaisesRegex(ValueError, "TLS server name"):
            self.serve([wan_tls.ORIGIN] * 2, protocol="TLSv1.2")
