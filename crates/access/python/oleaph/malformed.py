"""Bytes that do not read."""


class Malformed(ValueError):
    """Bytes that did not read as the key or the value a map holds."""
