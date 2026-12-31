"""Tells OpenTelemetry of calls, where ``opentelemetry-api`` 1.30 or later is."""

from ._told import Told

try:
    from ._otel import Traced
except ImportError:
    Traced = None


def told(space: str) -> Told:
    """Who is told of the calls that are made in the space named ``space``."""
    return Told() if Traced is None else Traced(space)
