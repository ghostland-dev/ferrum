#!/usr/bin/env python3
"""Fake Cloudflare DNS API for the ACME tests.

Knows one zone, checks the bearer token, and turns TXT records into calls to the
management API of pebble-challtestsrv, the DNS server Pebble queries.

    fake_cloudflare.py PORT ZONE TOKEN LOG
"""
import http.server
import json
import sys
import urllib.parse
import urllib.request

PORT, ZONE, TOKEN, LOG = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
CHALLTESTSRV = "http://127.0.0.1:8055"
records = {}


def challtestsrv(path, body):
    req = urllib.request.Request(CHALLTESTSRV + path, data=json.dumps(body).encode(), method="POST")
    urllib.request.urlopen(req, timeout=5).read()


class H(http.server.BaseHTTPRequestHandler):
    def reply(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log(self, line):
        with open(LOG, "a") as f:
            f.write(line + "\n")

    def authorized(self):
        if self.headers.get("authorization") != "Bearer " + TOKEN:
            self.reply(403, {"success": False, "errors": [{"code": 9109, "message": "Invalid access token"}]})
            return False
        return True

    def do_GET(self):
        if not self.authorized():
            return
        url = urllib.parse.urlparse(self.path)
        name = urllib.parse.parse_qs(url.query).get("name", [""])[0]
        self.log(f"zone? {name}")
        result = [{"id": "zone-1", "name": ZONE}] if url.path.endswith("/zones") and name == ZONE else []
        self.reply(200, {"success": True, "errors": [], "result": result})

    def do_POST(self):
        if not self.authorized():
            return
        rec = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))
        rid = f"rec-{len(records) + 1}"
        records[rid] = rec
        self.log(f"set {rec['name']}")
        # set-txt adds a value: a wildcard and its base name need two on one name.
        challtestsrv("/set-txt", {"host": rec["name"] + ".", "value": rec["content"]})
        self.reply(200, {"success": True, "errors": [], "result": {"id": rid}})

    def do_DELETE(self):
        if not self.authorized():
            return
        rid = self.path.rsplit("/", 1)[-1]
        rec = records.pop(rid, None)
        if rec:
            self.log(f"unset {rec['name']}")
            challtestsrv("/clear-txt", {"host": rec["name"] + "."})
        self.reply(200, {"success": True, "errors": [], "result": {"id": rid}})

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
