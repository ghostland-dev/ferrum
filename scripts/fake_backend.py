#!/usr/bin/env python3
"""Fake AI backend for the end-to-end tests.

POST /v1/json   -> JSON answer (cacheable) with a per-backend counter and OpenAI-style usage
GET  /v1/echo   -> JSON with the x-request-id and traceparent the backend received
POST /v1/messages                         -> Anthropic Messages API (JSON or SSE)
POST /v1beta/models/M:generateContent      -> Gemini API (JSON)
POST /v1beta/models/M:streamGenerateContent -> Gemini API (SSE)
POST anything   -> three SSE tokens prefixed with the backend name, then a usage chunk
GET  anything   -> "up" (health checks)

The Anthropic and Gemini endpoints check the API key headers (sk-ant-test, g-test) and
answer with what they received, so the tests can see the translation.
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

    def _status(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _sse(self, events):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for name, data in events:
            prefix = f"event: {name}\n" if name else ""
            self.wfile.write(f"{prefix}data: {json.dumps(data)}\n\n".encode())
            self.wfile.flush()
            time.sleep(0.02)

    def anthropic(self, req):
        if self.headers.get("x-api-key") != "sk-ant-test" or not self.headers.get("anthropic-version"):
            return self._status(401, {"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}})
        if req.get("model") == "claude-error":
            return self._status(400, {"type": "error", "error": {"type": "invalid_request_error", "message": "claude-error is not a model"}})
        text = f"claude system={req.get('system')} max_tokens={req.get('max_tokens')} turns={len(req['messages'])}"
        usage = {"input_tokens": 10, "output_tokens": 5}
        if not req.get("stream"):
            return self._json({"id": "msg_test", "type": "message", "role": "assistant", "model": req["model"],
                               "content": [{"type": "text", "text": text}], "stop_reason": "end_turn", "usage": usage})
        self._sse([
            ("message_start", {"type": "message_start", "message": {"id": "msg_test", "model": req["model"], "usage": {"input_tokens": 10, "output_tokens": 1}}}),
            ("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            ("ping", {"type": "ping"}),
            *[("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": w}}) for w in ("claude", " streamed")],
            ("content_block_stop", {"type": "content_block_stop", "index": 0}),
            ("message_delta", {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}),
            ("message_stop", {"type": "message_stop"}),
        ])

    def gemini(self, req):
        if self.headers.get("x-goog-api-key") != "g-test":
            return self._status(403, {"error": {"code": 403, "message": "API key not valid", "status": "PERMISSION_DENIED"}})
        model = self.path.split("/models/")[1].split(":")[0]
        system = req.get("systemInstruction", {}).get("parts", [{}])[0].get("text")
        text = f"gemini model={model} system={system} turns={len(req['contents'])}"
        usage = {"promptTokenCount": 4, "candidatesTokenCount": 6, "totalTokenCount": 10}
        if ":streamGenerateContent" not in self.path:
            return self._json({"candidates": [{"content": {"role": "model", "parts": [{"text": text}]}, "finishReason": "STOP"}],
                               "usageMetadata": usage, "modelVersion": model})
        self._sse([
            (None, {"candidates": [{"content": {"role": "model", "parts": [{"text": "gemini"}]}}], "usageMetadata": {"promptTokenCount": 4}}),
            (None, {"candidates": [{"content": {"role": "model", "parts": [{"text": " streamed"}]}, "finishReason": "STOP"}], "usageMetadata": usage}),
        ])

    def do_POST(self):
        global COUNT
        raw = self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path.startswith("/v1/messages"):
            return self.anthropic(json.loads(raw))
        if self.path.startswith("/v1beta/models/"):
            return self.gemini(json.loads(raw))
        if self.path.startswith("/v1/json"):
            with LOCK:
                COUNT += 1
                n = COUNT
            return self._json({"backend": NAME, "n": n,
                               "usage": {"prompt_tokens": 7, "completion_tokens": 5, "total_tokens": 12}})
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for tok in (NAME, " token1", " token2"):
            self.wfile.write(f"data: {tok}\n\n".encode())
            self.wfile.flush()
            time.sleep(0.05)
        self.wfile.write(b'data: {"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":3}}\n\n')
        self.wfile.write(b"data: [DONE]\n\n")

    def do_GET(self):
        if self.path.startswith("/v1/echo"):
            return self._json({"backend": NAME, "request_id": self.headers.get("x-request-id"),
                               "traceparent": self.headers.get("traceparent")})
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"up")

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
