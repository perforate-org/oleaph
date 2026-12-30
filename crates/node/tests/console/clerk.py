"""Answers each request with what it was asked."""

import http.server
import os


class Clerk(http.server.BaseHTTPRequestHandler):
    """Says what it was asked."""

    def do_POST(self):
        said = b"heard " + self.rfile.read(int(self.headers["content-length"]))
        self.send_response(201)
        self.send_header("content-length", str(len(said)))
        self.end_headers()
        self.wfile.write(said)


server = http.server.HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Clerk)
server.serve_forever()
