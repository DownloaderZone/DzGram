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
        raw.types.UpdateMasks(),
        raw.types.InputMaskSlug(slug="example"),
        raw.types.UpdateAgentSettings(settings=raw.types.agent.Settings(keys=[], model="example")),
        raw.functions.agent.GetModels(provider="example", query="test", limit=10),
        raw.functions.messages.GetMapPacks(version=1, roots=[5]),
        raw.types.CodeSettings(sim_status=raw.types.InputSimStatus(
            status=raw.types.SimMatchStatusMatched(), trigger="test", seq=1, check_date=2,
        )),
        raw.types.account.SimBindState(prompt=raw.types.SimBindPromptWarning(), last_seq=1),
        raw.functions.ephemeral.SendMessage(
            receiver_id=raw.types.InputUserSelf(), message="test", random_id=1, noforwards=True,
        ),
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
    assert raw.types.CodeSettings.ID == 0xF1313709
    assert raw.types.account.SimBindState.ID == 0x061636C5
    assert raw.functions.account.ConfirmSimBind.ID == 0x5A552844
    assert "auto_code_entry" in raw.functions.auth.SignIn.__slots__
    assert raw.types.UserFull.ID == 0x12C774AD
    assert raw.types.Message.ID == 0xF901A47E
    assert "transcribed" in raw.types.Message.__slots__
    assert "transcription_timestamps" in raw.types.Message.__slots__
    assert "display_metadata" in raw.types.DocumentAttributeVideo.__slots__
    assert raw.functions.messages.SendMedia.ID == 0x57AF76CA
    assert raw.functions.messages.EditMessage.ID == 0x56A3CBBD
    assert raw.functions.ephemeral.SendMessage.ID == 0xF3D2C453
    assert raw.functions.ephemeral.EditMessage.ID == 0x22BAE135
