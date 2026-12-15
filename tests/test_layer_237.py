from io import BytesIO

import pytest

from pyrogram import raw, types
from pyrogram.raw.all import layer
from pyrogram.raw.core import TLObject


def test_layer_is_accepted_by_telegram():
    # Telegram production still only accepts layer 234 (users and bots);
    # 235..238 all answer CONNECTION_LAYER_INVALID, verified live.
    assert layer == 234


@pytest.mark.parametrize(
    "value",
    [
        raw.types.FeedSettings(filter_ids=[1, 2], exclude_archive=True),
        raw.types.FeedSourcesSettings(exclude_archive=True, filter_ids=[1]),
        raw.types.account.SimBindState(bound=True, primary=True),
        raw.types.account.SimBindState(required=True, restricted=True, until_date=123),
        raw.types.account.SimBindChallenge(
            token="token", expires=3600, numbers=["+10000000000"]
        ),
        raw.types.InputSimInfo(carrier="Example", subscription_id=1),
        raw.types.InputSimBindDiagnosticSubscription(
            subscription_id=1, slot_index=0, sim_state=5
        ),
        raw.types.InputSimBindDiagnosticEvent(
            event_id="evt-1",
            trigger="manual",
            network="wifi",
            client_date=0,
            sim_present=True,
            subscriptions=[],
        ),
        raw.types.UpdateSimBindState(state=raw.types.account.SimBindState()),
        raw.types.UpdateForYouSettings(settings=raw.types.FeedSettings(filter_ids=[])),
        raw.types.InputFeedPost(peer=raw.types.InputPeerSelf(), msg_id=1),
        raw.types.InputFeedPostText(
            text=raw.types.TextWithEntities(text="hi", entities=[])
        ),
        raw.types.feed.HiddenChannel(peer=raw.types.PeerUser(user_id=1), hidden_at=123),
        raw.types.feed.HiddenChannels(
            count=0, items=[], chats=[], users=[], next_offset=""
        ),
        raw.types.Authorization(
            hash=1,
            device_model="",
            platform="",
            system_version="",
            api_id=1,
            app_name="",
            app_version="",
            date_created=0,
            date_active=0,
            ip="",
            country="",
            region="",
            sim_bind_primary=True,
        ),
        # pinned live definition: no settings field yet
        raw.types.feed.FeedMessages(settings=raw.types.FeedSettings(filter_ids=[]), messages=[], chats=[], users=[]),
        raw.types.feed.FeedMessagesNotModified(settings=raw.types.FeedSettings(filter_ids=[])),
    ],
)
def test_layer_237_wire_roundtrip(value):
    encoded = value.write()
    buffer = BytesIO(encoded)
    decoded = TLObject.read(buffer)
    assert type(decoded) is type(value)
    assert decoded.write() == encoded
    assert buffer.tell() == len(encoded)


@pytest.mark.parametrize(
    "value",
    [
        raw.functions.feed.GetSettings(),
        raw.functions.feed.SetSelectedTab(open_added=True),
        raw.functions.feed.SetExpandedView(expanded_view=True),
        raw.functions.feed.SetForYouSettings(
            translate_to_lang="en", do_not_translate_langs=["ru"]
        ),
        raw.functions.feed.TranslatePosts(posts=[], to_lang="en"),
        raw.functions.feed.GetHiddenChannels(offset="", limit=10),
        raw.functions.feed.SetChannelHidden(
            channel=raw.types.InputChannel(channel_id=1, access_hash=0),
            hidden=True,
        ),
        raw.functions.feed.GetForYou(limit=10, refresh=True),
        raw.functions.account.RequestSimBind(settings=raw.types.CodeSettings()),
        raw.functions.account.ConfirmSimBind(
            phone_code_hash="hash",
            phone_code="12345",
            sim=raw.types.InputSimInfo(carrier="Example"),
        ),
        raw.functions.account.RequestSimBindOutbound(),
        raw.functions.account.ConfirmSimBindOutbound(token="token"),
        raw.functions.account.GetSimBindState(),
        raw.functions.account.ReportSimState(sim_present=True),
        raw.functions.account.ReportSimBindDiagnostics(events=[]),
        raw.functions.messages.GetVoipModels(version=1),
        # pinned live definition: no settings field yet
        raw.functions.feed.GetFeed(filter_id=0, add_offset=0, hash=0, limit=10),
    ],
)
def test_layer_237_function_roundtrip(value):
    encoded = value.write()
    buffer = BytesIO(encoded)
    decoded = TLObject.read(buffer)
    assert type(decoded) is type(value)
    assert decoded.write() == encoded
    assert buffer.tell() == len(encoded)


def test_live_constructor_ids_are_preserved():
    # Re-hashed upstream at layer 237, but production at layer 234 still uses
    # the previous ids/layouts, so they must not change.
    assert raw.types.UserFull.ID == 0xB90C2AFD
    assert raw.types.messages.SponsoredMessages.ID == 0xFFDA656D
    assert raw.types.InputMessageReadMetric.ID == 0x402B4495
    assert raw.functions.channels.JoinChannel.ID == 0x7F6A1E22
    assert raw.types.feed.FeedMessages.ID == 0xDCF754B9
    assert raw.types.feed.FeedMessagesNotModified.ID == 0xDB1A3503
    assert raw.functions.feed.GetFeed.ID == 0x7E76D7D3

    assert "settings" in raw.types.feed.FeedMessages.__slots__
    assert "settings" in raw.types.feed.FeedMessagesNotModified.__slots__
    assert "settings" in raw.functions.feed.GetFeed.__slots__


def test_additive_flag_bits_are_merged():
    assert "sim_bind_primary" in raw.types.Authorization.__slots__
    assert "refresh" in raw.functions.feed.GetForYou.__slots__


def test_active_session_parses_sim_bind_primary():
    session = types.ActiveSession._parse(
        None,
        raw.types.Authorization(
            hash=1,
            device_model="",
            platform="",
            system_version="",
            api_id=1,
            app_name="",
            app_version="",
            date_created=0,
            date_active=0,
            ip="",
            country="",
            region="",
            sim_bind_primary=True,
        ),
    )

    assert session.is_sim_bind_primary is True
