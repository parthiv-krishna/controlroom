"""Mock services for the microVM test (./microvm.nix).

Usage:
  microvm-mocks forge ADDRESS PORT      a forge requiring `token <forge token>`
  microvm-mocks http-api ADDRESS PORT   a read-only HTTP API requiring the API key
  microvm-mocks public ADDRESS PORT     a site on the test LAN (the internet here)
  microvm-mocks accounts SOCKET MANIFEST
      a stand-in for the accounts service's credentials socket: maps the peer's uid to an
      agent through the manifest's egress_user, serves only that agent's accounts, and
      records each request (with the agent) in /run/fake-accounts/requests.jsonl
"""

import json
import os
import pwd
import socket
import struct
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

SECRETS = "/run/secrets"


def secret(name):
    with open(f"{SECRETS}/{name}") as f:
        return f.read().strip()


class Handler(BaseHTTPRequestHandler):
    kind = ""

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = urlparse(self.path).path
        if self.kind == "forge":
            if self.headers.get("Authorization") != f"token {secret('forge-token')}":
                self.reply(401, {"message": "token is required"})
            elif path == "/api/v1/user":
                self.reply(200, {"login": "agent-alpha"})
            else:
                self.reply(404, {"message": "not found"})
        elif self.kind == "http-api":
            if self.headers.get("X-Api-Key") != secret("api-key"):
                self.reply(401, {"message": "key is required"})
            elif path == "/api/v1/query":
                self.reply(200, {"status": "success", "data": ["demo service started"]})
            else:
                self.reply(404, {"message": "not found"})
        else:
            self.reply(200, {"site": "public"})


ACCOUNTS = {
    "mock": {
        "route": {
            "upstream": "http://127.0.0.1:4000",
            "header": "authorization",
            "format": "Bearer {}",
            "allow": ["GET /v1/models", "POST /v1/chat/completions"],
            "cache_ttl_secs": 60,
        },
    },
    "expired": {
        "route": {
            "upstream": "http://127.0.0.1:4000",
            "header": "authorization",
            "format": "Bearer {}",
            "allow": ["GET /v1/models"],
            "cache_ttl_secs": 60,
        },
    },
}


def answer(agent, request):
    account = request.get("account")
    if account not in agent["accounts"]:
        return {"error": {"kind": "not_declared", "message": f"{account} is not declared"}}
    if account not in ACCOUNTS:
        return {"error": {"kind": "unknown_account", "message": f"no account {account}"}}
    if request.get("method") == "route":
        return {"ok": ACCOUNTS[account]["route"]}
    if account == "expired":
        return {"error": {"kind": "signed_out", "message": "sign in again"}}
    return {"ok": {"token": secret("model-key")}}


def serve_accounts(path, manifest_path):
    with open(manifest_path) as f:
        agents = {a["egress_user"]: a for a in json.load(f)["agents"]}
    os.makedirs("/run/fake-accounts", exist_ok=True)
    record_lock = threading.Lock()
    if os.path.exists(path):
        os.remove(path)
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(path)
    os.chmod(path, 0o660)
    server.listen(16)

    def handle(conn):
        creds = conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
        _, uid, _ = struct.unpack("3i", creds)
        agent = agents.get(pwd.getpwuid(uid).pw_name)
        with conn, conn.makefile("rwb") as stream:
            for line in stream:
                request = json.loads(line)
                if agent is None:
                    reply = {"error": {"kind": "not_declared", "message": "not an agent"}}
                else:
                    reply = answer(agent, request)
                with record_lock, open("/run/fake-accounts/requests.jsonl", "a") as log:
                    name = agent["name"] if agent else None
                    log.write(json.dumps({"agent": name, **request}) + "\n")
                stream.write(json.dumps(reply).encode() + b"\n")
                stream.flush()

    while True:
        conn, _ = server.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


def main():
    kind = sys.argv[1]
    if kind == "accounts":
        serve_accounts(sys.argv[2], sys.argv[3])
        return
    address, port = sys.argv[2], int(sys.argv[3])
    Handler.kind = kind
    ThreadingHTTPServer((address, port), Handler).serve_forever()


main()
