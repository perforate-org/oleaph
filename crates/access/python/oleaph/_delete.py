"""What a function returns to delete the key it was asked about."""

from enum import Enum
from typing import Final


class Delete(Enum):
    """The type of :data:`DELETE`."""

    DELETE = "DELETE"


DELETE: Final = Delete.DELETE
"""What the function given to :meth:`Space.update` returns to delete the key."""
