"""Local sites for the certificate trial: makes their certificates, and serves them."""

import datetime
import functools
import http.server
import pathlib
import ssl
import threading

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import AuthorityInformationAccessOID, ExtendedKeyUsageOID, NameOID

DAY = datetime.timedelta(days=1)


class Authority:
    def __init__(self, name, issuer=None):
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.certificate = make_certificate(name, self.key, issuer or self, authority=True)


def make_certificate(name, key, issuer, authority=False, fetch_from=None, days=(-30, 60)):
    now = datetime.datetime.now(datetime.UTC)
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    itself = issuer.key is key
    builder = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject if itself else issuer.certificate.subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now + days[0] * DAY)
        .not_valid_after(now + days[1] * DAY)
        .add_extension(x509.BasicConstraints(ca=authority, path_length=None), critical=True)
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
        .add_extension(
            x509.AuthorityKeyIdentifier.from_issuer_public_key(issuer.key.public_key()), critical=False
        )
        .add_extension(
            x509.KeyUsage(
                digital_signature=True,
                key_cert_sign=authority,
                crl_sign=authority,
                content_commitment=False,
                key_encipherment=False,
                data_encipherment=False,
                key_agreement=False,
                encipher_only=False,
                decipher_only=False,
            ),
            critical=True,
        )
    )
    if not authority:
        builder = builder.add_extension(
            x509.SubjectAlternativeName([x509.DNSName("localhost")]), critical=False
        ).add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
    if fetch_from:
        address = x509.AccessDescription(
            AuthorityInformationAccessOID.CA_ISSUERS, x509.UniformResourceIdentifier(fetch_from)
        )
        builder = builder.add_extension(x509.AuthorityInformationAccess([address]), critical=False)
    return builder.sign(issuer.key, hashes.SHA256())


class Page(http.server.BaseHTTPRequestHandler):
    def __init__(self, *arguments, kind, body, requests):
        self.kind, self.body, self.requests = kind, body, requests
        super().__init__(*arguments)

    def do_GET(self):
        self.requests.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", self.kind)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *arguments):
        pass


class Server(http.server.ThreadingHTTPServer):
    context = None

    def finish_request(self, request, client_address):
        # The handshake happens on the connection's own thread, so that an idle connection can't block the others.
        if self.context:
            request.settimeout(20)
            try:
                request = self.context.wrap_socket(request, server_side=True)
            except OSError:
                return
        super().finish_request(request, client_address)


def serve(kind, body, context=None):
    """Serves the body on a port of its own. Returns the port, and the list that collects the paths asked for."""
    requests = []
    server = Server(("127.0.0.1", 0), functools.partial(Page, kind=kind, body=body, requests=requests))
    server.context = context
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port, requests


def to_pem(certificate):
    return certificate.public_bytes(serialization.Encoding.PEM)


def make_sites(folder):
    """Starts the sites. Returns their URLs, titles, and whether each one should load, and what to install."""
    folder = pathlib.Path(folder)
    folder.mkdir(exist_ok=True)
    first_root = Authority("Trial Root 1")
    first_issuer = Authority("Trial Issuer 1", first_root)
    stored_issuer = Authority("Trial Issuer 2", first_root)
    second_root = Authority("Trial Root 2")
    second_issuer = Authority("Trial Issuer 3", second_root)

    issuer_port, fetched = serve(
        "application/pkix-cert", first_issuer.certificate.public_bytes(serialization.Encoding.DER)
    )
    address = f"http://localhost:{issuer_port}/issuer.crt"
    # Name, issuer, certificates sent after the site's own, options, and if the site should load.
    kinds = [
        ("Full chain", first_issuer, [first_issuer], {}, True),
        ("Issuer from its address", first_issuer, [], {"fetch_from": address}, True),
        ("Issuer from the store", stored_issuer, [], {}, True),
        ("Second root, issuer sent", second_issuer, [second_issuer], {}, False),
        ("Second root, issuer not sent", second_issuer, [], {}, False),
        ("Expired", first_issuer, [first_issuer], {"days": (-60, -30)}, False),
    ]
    sites = []
    for number, (name, issuer, sent, options, loads) in enumerate(kinds):
        key = ec.generate_private_key(ec.SECP256R1())
        chain = [make_certificate("localhost", key, issuer, **options), *(one.certificate for one in sent)]
        path = folder / f"site-{number}.pem"
        path.write_bytes(
            key.private_bytes(
                serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
            )
            + b"".join(map(to_pem, chain))
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(path)
        title = f"Local site {number}"
        body = f"<!DOCTYPE html><title>{title}</title><h1>{name}</h1>".encode()
        port, requests = serve("text/html; charset=utf-8", body, context)
        sites.append((name, f"https://localhost:{port}/", title, loads, requests))

    install = []
    for store, one in ("Root", first_root), ("CA", stored_issuer), ("CA", second_issuer):
        path = folder / f"{one.certificate.subject.rdns[0].rfc4514_string()[3:].replace(' ', '-')}.crt"
        path.write_bytes(to_pem(one.certificate))
        install.append((store, path))
    return sites, install, fetched
