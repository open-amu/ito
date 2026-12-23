"""Temporary Linux test certificates. Never write to the machine trust store."""

from pathlib import Path
import subprocess


def issue(root: Path) -> None:
    """Use one ephemeral signing key and a second, unrelated trust anchor."""
    def openssl(*args: str) -> None:
        # Suppress key generation details. Outputs are confined to a 0700
        # test directory removed after the HTTPS clients have exited.
        subprocess.run(["openssl", *args], cwd=root, umask=0o077, timeout=15,
                       check=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL)

    key = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes")
    for name in ("issuer", "unrelated"):
        openssl("req", "-x509", *key, "-days", "1", "-subj", f"/CN=Ito test {name}",
                "-addext", "basicConstraints=critical,CA:TRUE",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                "-keyout", f"{name}.key", "-out", f"{name}.pem")
    openssl("req", "-new", *key, "-keyout", "leaf.key", "-subj", "/CN=test.invalid",
            "-out", "leaf.csr")
    (root / "index").touch()
    (root / "serial").write_text("01\n")
    (root / "config").write_text("""
[ca]
default_ca = temporary
[temporary]
certificate = issuer.pem
private_key = issuer.key
database = index
serial = serial
new_certs_dir = .
default_md = sha256
unique_subject = no
policy = names
[names]
commonName = supplied
[valid]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:tracker.invalid
[wrong_host]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:other.invalid
""")
    for name in ("valid", "wrong_host", "expired"):
        # Explicit UTC dates avoid relying on negative lifetimes. Only
        # the validity interval differs between the valid and expired leaves.
        dates = ("-startdate", "200101000000Z", "-enddate", "200102000000Z")
        openssl("ca", "-config", "config", "-batch", "-notext", "-in", "leaf.csr",
                "-extensions", "wrong_host" if name == "wrong_host" else "valid",
                "-out", f"{name}.pem", *(dates if name == "expired" else ("-days", "1")))
