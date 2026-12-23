"""One TLS connection may repeat its ClientHello, never change its tracker name."""

from pathlib import Path
import ssl
import unittest
from unittest.mock import MagicMock, patch

import wan_tls


class TrackerHandshakeTests(unittest.TestCase):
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
