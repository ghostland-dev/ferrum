#!/usr/bin/env python3
"""Fake AI backend for the end-to-end tests.

POST /v1/json   -> JSON answer (cacheable), includes a per-backend counter
GET  /v1/echo   -> JSON with the x-request-id the backend received
POST anything   -> three SSE tokens prefixed with the backend name
GET  anything   -> "up" (health checks)
"""
import http.server
import json
import sys
import threading
import time

PORT, NAME = int(sys.argv[1]), sys.argv[2]
COUNT = 0
LOCK = threading.Lock()


class H(http.server.BaseHTTPRequestHandler):
    def _json(self, obj):
        body = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        global COUNT
        self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path.startswith("/v1/json"):
            with LOCK:
                COUNT += 1
                n = COUNT
            return self._json({"backend": NAME, "n": n})
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for tok in (NAME, " token1", " token2"):
            self.wfile.write(f"data: {tok}\n\n".encode())
            self.wfile.flush()
            time.sleep(0.05)

    def do_GET(self):
        if self.path.startswith("/v1/echo"):
            return self._json({"backend": NAME, "request_id": self.headers.get("x-request-id")})
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"up")

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
