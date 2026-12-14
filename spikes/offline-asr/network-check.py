"""Verify the inference sandbox denies an otherwise reachable loopback socket."""

import socket
import subprocess
import sys

client = """
import errno
import socket
import sys
try:
    socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=2).close()
except OSError as error:
    if error.errno in (errno.EPERM, errno.EACCES):
        sys.exit(23)
    raise
"""

with socket.create_server(("127.0.0.1", 0)) as server:
    port = str(server.getsockname()[1])
    command = [sys.executable, "-c", client, port]
    subprocess.run(command, check=True)
    connection, _ = server.accept()
    connection.close()
    denied = subprocess.run(["/usr/bin/sandbox-exec", "-p", sys.argv[1], *command])
    if denied.returncode != 23:
        sys.exit("The model sandbox did not deny the verified local TCP endpoint.")
print("Sandbox denied a reachable TCP endpoint with a permissions error.")
