"""Adds to what an app of the space `ledger` counts, for each request."""

import http.server
import os
import urllib.request


class Clerk(http.server.BaseHTTPRequestHandler):
    """Answers with what it was asked and what the app counted."""

    def do_POST(self):
        asked = self.rfile.read(int(self.headers["content-length"])).decode()
        call = urllib.request.Request(
            "http://shop.ledger.oleaph.internal/add?key=n&arg=2", method="POST"
        )
        with urllib.request.urlopen(call) as reply:
            said = f"{asked} {reply.read().decode()}".encode()
        self.send_response(201)
        self.send_header("content-length", str(len(said)))
        self.end_headers()
        self.wfile.write(said)


server = http.server.HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Clerk)
server.serve_forever()
