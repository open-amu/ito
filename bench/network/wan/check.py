"""Run a single isolated WAN participant on the local Docker Linux VM."""

import json

from . import docker
from .scenario import Request, SCENARIOS, require
from .validation import FIELDS as GUEST_FIELDS, derive


FIELDS = GUEST_FIELDS | {"image_digest", "revision_digest"}


def unique(items):
    values = dict(items)
    require(len(items) == len(values))
    return values


def execute(image, revision, scenario, mode, piece_bytes, peers, smoke=False, playback=""):
    """Full windows are 60 + 600 s. Diagnostics carry smoke=1 and cannot be promoted."""
    request = Request(revision, scenario, mode, piece_bytes, peers, smoke, playback).validate()
    docker.digest(image)
    raw = docker.capture(image, request)
    try:
        require(0 < len(raw) <= 4 << 20 and raw.isascii() and len(raw.splitlines()) == 1)
        source = json.loads(raw, object_pairs_hook=unique)
        result = derive(source, request)
    except (ValueError, KeyError, TypeError, RecursionError):
        raise ValueError("invalid isolated WAN evidence") from None
    return dict(result, image_digest=list(bytes.fromhex(image[7:])),
                revision_digest=list(bytes.fromhex(revision)))
