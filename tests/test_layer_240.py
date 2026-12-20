from io import BytesIO

import pytest

from pyrogram import raw
from pyrogram.raw.all import layer
from pyrogram.raw.core import TLObject


def test_layer_240_header():
    assert layer == 240


@pytest.mark.parametrize(
    "value",
    [
        raw.types.TranscriptionTimestamp(offset=0, time_ms=500),
        raw.types.UpdateChannelTooLong(
            channel_id=123,
            pts=10,
            last_msg_id=50,
            last_msg_date=1700000000,
            read_inbox_max_id=45,
            read_outbox_max_id=48,
        ),
        raw.types.Rect(x=0, y=0, w=1, h=1),
        raw.types.VideoMessageShapeCircle(),
        raw.types.VideoMessageShapeHeart(),
        raw.types.VideoMessageShapeHexagon(),
        raw.types.VideoMessageShapeSquircle(),
        raw.types.VideoMessageDisplayMetadata(events=[]),
        raw.functions.payments.GetUnlistedStarGifts(gift_ids=[], offset="", limit=10),
        raw.functions.fragment.AssignUsername(username="example"),
    ],
)
def test_layer_240_wire_roundtrip(value):
    encoded = value.write()
    buffer = BytesIO(encoded)
    decoded = TLObject.read(buffer)
    assert type(decoded) is type(value)
    assert decoded.write() == encoded
    assert buffer.tell() == len(encoded)


def test_layer_240_new_fields_and_ids():
    assert raw.types.UserFull.ID == 0x12C774AD
    assert raw.types.Message.ID == 0xF901A47E
    assert "transcribed" in raw.types.Message.__slots__
    assert "transcription_timestamps" in raw.types.Message.__slots__
    assert "display_metadata" in raw.types.DocumentAttributeVideo.__slots__
    assert raw.functions.messages.SendMedia.ID == 0x57AF76CA
    assert raw.functions.messages.EditMessage.ID == 0x56A3CBBD
    assert raw.functions.ephemeral.SendMessage.ID == 0xF3D2C453
    assert raw.functions.ephemeral.EditMessage.ID == 0x22BAE135
