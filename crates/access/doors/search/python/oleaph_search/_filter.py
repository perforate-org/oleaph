"""Values in filters."""

import math
from collections.abc import Sequence

type FilterValue = str | float | bool | None
"""What a filter compares a field with."""


def literal(value: FilterValue | Sequence[FilterValue]) -> str:
    """`value` as a filter has it, so that it is not read as a part of the condition.

    >>> f"customer = {literal(name)} AND state IN {literal(['paid', 'sent'])}"
    """
    match value:
        case str():
            return "'" + value.replace("'", "''") + "'"
        case None:
            return "NULL"
        case bool():
            return "TRUE" if value else "FALSE"
        case int() | float():
            if not math.isfinite(value):
                raise ValueError(f"a filter compares with no {value}")
            return repr(value)
        case _:
            return "(" + ", ".join(literal(one) for one in value) + ")"
