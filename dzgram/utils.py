from datetime import datetime, timezone


def zero_datetime():
    return datetime.fromtimestamp(0, timezone.utc)
