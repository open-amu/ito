"""Launch an immutable, preloaded image on a local Unix socket only."""

from contextlib import contextmanager
import os
import re
import subprocess
import tempfile
import uuid

from .scenario import require


def digest(image):
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", image))
    return image


def engine():
    endpoint = os.environ.get("DOCKER_HOST")
    if not endpoint:
        endpoint = subprocess.check_output(
            ["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"],
            text=True, timeout=10, stderr=subprocess.DEVNULL,
        ).strip()
    require(re.fullmatch(r"unix:///[^\r\n]+", endpoint))
    return ["docker", "--host", endpoint]


@contextmanager
def container(docker, image, options, arguments):
    """Only remove the new container identified by create, including on timeout."""
    name = "ito-e5-wan-" + uuid.uuid4().hex
    command = [*docker, "create", "--name", name, "--network=none", "--pull=never",
               "--entrypoint=/usr/bin/python3", *options, digest(image), *arguments]
    token = subprocess.check_output(command, timeout=30, text=True, stderr=subprocess.DEVNULL).strip()
    require(re.fullmatch("[0-9a-f]{64}", token))
    try:
        yield token
    finally:
        subprocess.run([*docker, "rm", "-fv", token], timeout=30, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def capture(image, request):
    """No host mounts. The guest's native volume must support physical ownership."""
    docker = engine()
    options = [
        "--read-only", "--security-opt=no-new-privileges", "--user=0:0",
        "--cap-drop=ALL", "--cap-add=NET_ADMIN", "--cap-add=SETUID",
        "--cap-add=SETGID", "--cap-add=CHOWN", "--pids-limit=256",
        "--mount=type=volume,dst=/bench,volume-nocopy", "--workdir=/opt/ito",
    ]
    args = ["-I", "-B", "/opt/ito/bench/network/wan/setup.py", *request.arguments()]
    with container(docker, image, options, args) as token, tempfile.TemporaryFile() as output:
        subprocess.run([*docker, "start", "-a", token], check=True, timeout=request.seconds + 300,
                       stdout=output, stderr=subprocess.DEVNULL)
        require(0 < output.tell() <= 4 << 20)
        output.seek(0)
        return output.read()
