# A mock OIDC provider for the VM end-to-end test (./e2e.nix; test-only): discovery, the
# signing key, authorize, token (the client authenticates with client_secret_basic) and
# userinfo. It signs in the user a browser picked at /login?user=<subject> (a cookie on the
# provider's own origin, so each browser context is its own user) with that user's groups, at
# once: there is no login form. PKCE isn't checked.
#
#   mock-idp <issuer, e.g. http://127.0.0.1:4100> <client secret file>

import base64
import json
import secrets
import sys
import time
import urllib.parse
from http.cookies import SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import padding, rsa

ISSUER = sys.argv[1]
CLIENT_ID = "controlroom"
with open(sys.argv[2]) as f:
    CLIENT_SECRET = f.read().strip()
# The users: alice signs in through `users`; bob is an admin too.
USERS = {
    "alice": {"name": "Alice", "groups": ["users"]},
    "bob": {"name": "Bob", "groups": ["users", "admins"]},
}

KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def b64_int(n: int) -> str:
    return b64(n.to_bytes((n.bit_length() + 7) // 8, "big"))


PUBLIC = KEY.public_key().public_numbers()
JWKS = {"keys": [{"kty": "RSA", "kid": "k1", "use": "sig", "alg": "RS256", "n": b64_int(PUBLIC.n), "e": b64_int(PUBLIC.e)}]}
DISCOVERY = {
    "issuer": ISSUER,
    "authorization_endpoint": f"{ISSUER}/authorize",
    "token_endpoint": f"{ISSUER}/token",
    "userinfo_endpoint": f"{ISSUER}/userinfo",
    "jwks_uri": f"{ISSUER}/jwks",
    "response_types_supported": ["code"],
    "subject_types_supported": ["public"],
    "id_token_signing_alg_values_supported": ["RS256"],
    "token_endpoint_auth_methods_supported": ["client_secret_basic"],
    "code_challenge_methods_supported": ["S256"],
}

# Issued codes (subject and nonce) and access tokens (subject).
CODES: dict[str, tuple[str, str]] = {}
TOKENS: dict[str, str] = {}


def id_token(subject: str, nonce: str) -> str:
    now = int(time.time())
    user = USERS[subject]
    claims = {
        "iss": ISSUER, "sub": subject, "aud": CLIENT_ID, "iat": now, "exp": now + 600,
        "nonce": nonce, "name": user["name"], "groups": user["groups"],
    }
    header = {"alg": "RS256", "typ": "JWT", "kid": "k1"}
    signed = f"{b64(json.dumps(header).encode())}.{b64(json.dumps(claims).encode())}"
    signature = KEY.sign(signed.encode(), padding.PKCS1v15(), hashes.SHA256())
    return f"{signed}.{b64(signature)}"


class Handler(BaseHTTPRequestHandler):
    def reply(self, status: int, body: bytes, content_type: str, headers: dict[str, str] | None = None) -> None:
        self.send_response(status)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(body)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def json(self, value: object, status: int = 200) -> None:
        self.reply(status, json.dumps(value).encode(), "application/json")

    def do_GET(self) -> None:
        url = urllib.parse.urlparse(self.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        if url.path == "/.well-known/openid-configuration":
            self.json(DISCOVERY)
        elif url.path == "/jwks":
            self.json(JWKS)
        elif url.path == "/login" and query.get("user") in USERS:
            user = query["user"]
            self.reply(200, f"signed in as {user}\n".encode(), "text/plain", {"set-cookie": f"mock_user={user}; Path=/"})
        elif url.path == "/authorize":
            cookie = SimpleCookie(self.headers.get("cookie", ""))
            user = cookie["mock_user"].value if "mock_user" in cookie else None
            if user not in USERS or query.get("client_id") != CLIENT_ID:
                self.reply(403, b"pick a user at /login first\n", "text/plain")
                return
            code = secrets.token_urlsafe(16)
            CODES[code] = (user, query.get("nonce", ""))
            back = query["redirect_uri"] + "?" + urllib.parse.urlencode({"code": code, "state": query.get("state", "")})
            self.reply(302, b"", "text/plain", {"location": back})
        elif url.path == "/userinfo":
            token = self.headers.get("authorization", "").removeprefix("Bearer ")
            subject = TOKENS.get(token)
            if subject is None:
                self.json({"error": "invalid_token"}, 401)
                return
            self.json({"sub": subject, "name": USERS[subject]["name"], "groups": USERS[subject]["groups"]})
        else:
            self.reply(404, b"not found\n", "text/plain")

    def do_POST(self) -> None:
        if urllib.parse.urlparse(self.path).path != "/token":
            self.reply(404, b"not found\n", "text/plain")
            return
        form = dict(urllib.parse.parse_qsl(self.rfile.read(int(self.headers.get("content-length", "0"))).decode()))
        basic = self.headers.get("authorization", "").removeprefix("Basic ")
        client = base64.b64decode(basic).decode() if basic else ""
        client_id, _, secret = client.partition(":")
        if urllib.parse.unquote_plus(client_id) != CLIENT_ID or urllib.parse.unquote_plus(secret) != CLIENT_SECRET:
            self.json({"error": "invalid_client"}, 401)
            return
        issued = CODES.pop(form.get("code", ""), None)
        if form.get("grant_type") != "authorization_code" or issued is None:
            self.json({"error": "invalid_grant"}, 400)
            return
        subject, nonce = issued
        token = secrets.token_urlsafe(24)
        TOKENS[token] = subject
        self.json({"access_token": token, "token_type": "Bearer", "expires_in": 600, "id_token": id_token(subject, nonce)})


port = urllib.parse.urlparse(ISSUER).port
ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
