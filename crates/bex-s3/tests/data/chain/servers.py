# The S3 servers of tests/issuers.rs on Windows, where a server in the test itself is of no use: SChannel builds the
# whole chain for a server too, and fetches what is missing for it. Python has a TLS of its own and sends what is in the
# file. Any request gets the listing of a bucket.
#   python.exe servers.py <the folder with near.pem ...>
import os, socket, ssl, sys, threading

HERE = os.path.abspath(sys.argv[1])
BODY = (b"<ListBucketResult><IsTruncated>false</IsTruncated>"
        b"<Contents><Key>a.txt</Key><Size>1</Size></Contents></ListBucketResult>")
ANSWER = b"HTTP/1.1 200 OK\r\ncontent-length: %d\r\n\r\n" % len(BODY) + BODY


def serve(plain, context):
    try:
        plain.settimeout(60)
        with context.wrap_socket(plain, server_side=True) as s:
            got = b""
            while data := s.recv(65536):
                got += data
                while b"\r\n\r\n" in got:
                    got = got.split(b"\r\n\r\n", 1)[1]
                    s.sendall(ANSWER)
    except OSError:
        pass  # whoever refuses the certificate hangs up


def listen(port, name):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(os.path.join(HERE, name + ".pem"), os.path.join(HERE, name + ".key"))
    server = socket.create_server(("127.0.0.1", port))
    while True:
        threading.Thread(target=serve, args=(server.accept()[0], context), daemon=True).start()


for at, name in enumerate(["near", "far", "kinds", "nowhere"]):
    threading.Thread(target=listen, args=(47821 + at, name), daemon=True).start()
print("listening", flush=True)
threading.Event().wait()
