"""One deterministic BEP 29 peer for an unshaped loopback link.

The fixture uses small stop-and-wait writes and cumulative ACKs. There is
no retransmission or fallback to TCP. The watchdog in seed.py bounds the
entire transaction.
"""

import struct
import time


class Utp:
    HEADER = struct.Struct("!BBHIIIHH")
    DATA, STATE, SYN = 0x01, 0x21, 0x41

    def __init__(self, sock, syn=None):
        self.sock = sock
        self.sequence = 1
        self.ack = 0
        self.delay = 0
        self.buffer = bytearray()
        if syn is None:
            self.receive_id, self.send_id = 901, 902
            self._send(self.SYN)
            assert self._receive(handshake=True) == 1
        else:
            kind, extension, self.send_id, stamp, _, _, self.ack, _ = self.HEADER.unpack(syn)
            assert kind == self.SYN and not extension
            self.receive_id = (self.send_id + 1) & 0xffff
            self.delay = (self._micros() - stamp) & 0xffffffff
            self._send(self.STATE)

    @staticmethod
    def _micros():
        return (time.monotonic_ns() // 1000) & 0xffffffff

    def _send(self, kind, data=b""):
        connection = self.receive_id if kind == self.SYN else self.send_id
        packet = self.HEADER.pack(kind, 0, connection, self._micros(),
                                  self.delay, 65536, self.sequence, self.ack) + data
        assert self.sock.send(packet) == len(packet)
        if kind != self.STATE:
            self.sequence += 1

    def _receive(self, handshake=False):
        packet = self.sock.recv(65535)
        kind, extension, connection, stamp, _, _, sequence, ack = self.HEADER.unpack_from(packet)
        assert connection == self.receive_id
        self.delay = (self._micros() - stamp) & 0xffffffff
        cursor = self.HEADER.size
        while extension:
            extension, size = packet[cursor:cursor + 2]
            cursor += 2 + size
            assert cursor <= len(packet)
        if handshake:
            assert kind == self.STATE
            self.ack = (sequence - 1) & 0xffff
        elif kind == self.DATA:
            assert sequence == (self.ack + 1) & 0xffff
            self.ack = sequence
            self.buffer.extend(packet[cursor:])
            assert len(self.buffer) <= 65536
            self._send(self.STATE)
        else:
            assert kind == self.STATE
        return ack

    def sendall(self, data):
        for start in range(0, len(data), 1100):
            self._send(self.DATA, data[start:start + 1100])
            while self._receive() != self.sequence - 1:
                pass

    def recv(self, size):
        while not self.buffer:
            self._receive()
        result = bytes(self.buffer[:size])
        del self.buffer[:size]
        return result
