"""Loopback-only Anthropic streaming responder for synthetic installed turns."""

from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading

from native_notice_inference import REPLY, anthropic_events

SEED = "Synthetic fixture seed."
BUSY = "Synthetic held turn."
FRESH = "Fresh synthetic followup."
FAILURE = "SyntheticRejection"


def marker(account, generation):
    return f"synthetic-only-{account}-{generation}"


class Listener(ThreadingHTTPServer):
    def __init__(self, address, listener=None):
        if address[0] != "127.0.0.1":
            raise ValueError("loopback required")
        super().__init__(address, Handler, bind_and_activate=listener is None)
        if listener is not None:
            self.socket.close()
            self.socket = listener
        self.accounts = {"Bearer " + marker(name, n): (name, n)
                         for name in ("alpha", "beta") for n in (1, 2)}
        self.reject = None
        self.hold = False
        self.held = threading.Event()
        self.release = threading.Event()
        self.completed = Counter()
        self.rejections = 0

    def start(self):
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        # Never include request content in diagnostics.
        pass

    def __exit__(self, *_):
        self.release.set()
        self.shutdown()
        self.server_close()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.path.partition("?")[0] != "/v1/messages":
            return self.send_error(404)
        self.connection.settimeout(5)
        size = self.headers.get("Content-Length", "")
        if not size.isdecimal() or len(size) > 8 or int(size) > 2**21:
            return self.send_error(413)
        body = self.rfile.read(int(size))
        server = self.server
        account = server.accounts.get(self.headers.get("Authorization"))
        if not account or account == server.reject:
            if account:
                server.rejections += 1
            return self.reply(401, "application/json", json.dumps({
                "type": "error", "error": {"type": "authentication_error",
                                          "message": "Synthetic credential rejected"},
            }).encode())

        messages = json.dumps(json.loads(body)["messages"])
        turn = next((key for key in (FRESH, FAILURE, BUSY, SEED) if key in messages), None)
        if server.hold and turn == BUSY:
            server.held.set()
            if not server.release.wait(45):
                return self.send_error(504)
        stream = "".join(
            f"event: {event}\ndata: {json.dumps({'type': event, **payload})}\n\n"
            for event, payload in anthropic_events()
        )
        self.reply(200, "text/event-stream", stream.encode())
        if turn:
            continued = SEED in messages and REPLY in messages
            server.completed[account, turn, continued] += 1

    def reply(self, status, kind, data):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
