#!/usr/bin/env python3
import socketserver
import struct
import sys

REGS = [7, 0] + list(struct.unpack(">HH", struct.pack(">f", 21.25))) + [0] * 20


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        while True:
            head = self.request.recv(7)
            if len(head) < 7:
                return
            tid, _, length, unit = struct.unpack(">HHHB", head)
            function, offset, count = struct.unpack(">BHH", self.request.recv(length - 1))
            words = REGS[offset : offset + count]
            body = struct.pack(">BB", function, 2 * count) + b"".join(struct.pack(">H", w) for w in words)
            self.request.sendall(struct.pack(">HHHB", tid, 0, len(body) + 1, unit) + body)


server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
with open(sys.argv[1], "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
