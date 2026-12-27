class ListenerStopped(Exception):
    """The listener was explicitly stopped or its dispatcher closed."""


class ListenerTimeout(TimeoutError):
    """No matching update arrived before the listener deadline."""
