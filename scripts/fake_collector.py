#!/usr/bin/env python3
"""Fake OpenTelemetry collector for the end-to-end tests.

Accepts OTLP/HTTP exports on POST /v1/traces and appends the hex of every body to a file,
so the tests can look for a trace id without decoding protobuf.
"""
import http.server
import sys

PORT, OUT = int(sys.argv[1]), sys.argv[2]


class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path == "/v1/traces":
            with open(OUT, "a") as f:
                f.write(body.hex() + "\n")
        self.send_response(200)
        self.send_header("content-type", "application/x-protobuf")
        self.send_header("content-length", "0")
        self.end_headers()

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
