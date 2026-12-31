"""The cluster that ``examples/node.sh`` runs."""

from pathlib import Path

import oleaph
from oleaph.client import Connecting

_KEPT = Path(__file__).parent.parent / ".cluster"


def join() -> Connecting:
    """Joins the cluster as the client its node lets in."""
    url = (_KEPT / "url").read_text("utf-8").strip()
    return oleaph.connect(url, key_dir=_KEPT / "client")
