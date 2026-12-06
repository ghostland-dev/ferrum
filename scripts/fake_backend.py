#!/usr/bin/env python3
"""Fake AI backend for tests: streams a few SSE tokens prefixed with its name."""
import sys, time, http.server

PORT, NAME = int(sys.argv[1]), sys.argv[2]

class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for tok in (NAME, " token1", " token2"):
            self.wfile.write(f"data: {tok}\n\n".encode())
            self.wfile.flush()
            time.sleep(0.05)

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"up")

    def log_message(self, *a):
        pass

http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
