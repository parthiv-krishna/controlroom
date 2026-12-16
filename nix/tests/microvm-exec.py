"""Test-only command channel into an agent VM (./microvm.nix), on the guest agent daemon's
vsock port until that daemon exists.

Usage:
  microvm-exec serve PORT              in the guest: run each request's command as this user
                                       in a login shell, streaming its output, then its status
  microvm-exec run SOCKET PORT COMMAND on the host: the hybrid vsock handshake on SOCKET, then
                                       COMMAND; prints its output and exits with its status

One request per connection: a JSON line {"cmd": "..."}; the answer is the command's output
(stdout and stderr), then "\n<<rc=N>>\n".
"""

import json
import socket
import subprocess
import sys
import threading

MARKER = b"\n<<rc="


def serve(port):
    server = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    server.bind((socket.VMADDR_CID_ANY, port))
    server.listen(16)

    def handle(conn):
        with conn, conn.makefile("rb") as stream:
            command = json.loads(stream.readline())["cmd"]
            process = subprocess.Popen(
                ["bash", "-lc", command],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            assert process.stdout is not None
            for chunk in iter(lambda: process.stdout.read1(65536), b""):
                conn.sendall(chunk)
            conn.sendall(MARKER + str(process.wait()).encode() + b">>\n")

    while True:
        conn, _ = server.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


def run(path, port, command):
    conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    conn.connect(path)
    conn.sendall(f"CONNECT {port}\n".encode())
    reply = b""
    while not reply.endswith(b"\n"):
        byte = conn.recv(1)
        if not byte:
            sys.exit(f"guest port {port} refused the connection")
        reply += byte
    if not reply.startswith(b"OK "):
        sys.exit(f"vsock handshake failed: {reply!r}")
    conn.sendall(json.dumps({"cmd": command}).encode() + b"\n")
    data = b""
    while chunk := conn.recv(65536):
        data += chunk
    output, marker, tail = data.rpartition(MARKER)
    if not marker:
        sys.stdout.write(data.decode(errors="replace"))
        sys.exit("the guest closed the connection without a status")
    sys.stdout.write(output.decode(errors="replace"))
    sys.exit(int(tail.split(b">>")[0]))


def main():
    if sys.argv[1] == "serve":
        serve(int(sys.argv[2]))
    else:
        run(sys.argv[2], int(sys.argv[3]), sys.argv[4])


main()
