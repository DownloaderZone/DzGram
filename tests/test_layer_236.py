from io import BytesIO

import pytest

from pyrogram import raw, types
from pyrogram.raw.all import layer
from pyrogram.raw.core import TLObject


def test_layer_is_accepted_by_telegram():
    # Telegram production only accepts layer 234 for both users and bots
    # (verified live: 235..240 all answer CONNECTION_LAYER_INVALID), so the
    # newer constructors ship under the last accepted layer number.
    assert layer == 234


@pytest.mark.parametrize(
    "value",
    [
        # layer 236 preview constructors, merged under layer 234
        raw.types.FeedPosition(date=0, peer=raw.types.PeerUser(user_id=1), id=1),
        raw.types.feed.InterestCategory(id=1, title="Tech"),
        raw.types.feed.InterestCategories(categories=[], selected=[1]),
        raw.types.feed.InterestCategoriesNotModified(),
        raw.types.feed.ForYouFeed(items=[], chats=[], users=[]),
        raw.types.feed.FeedMessagesNotModified(),
        raw.types.FeedItemInterestCategories(),
        raw.types.FeedItemMessage(
            message=raw.types.MessageEmpty(id=1, peer_id=raw.types.PeerUser(user_id=1))
        ),
        raw.types.BotProfileWidget(payload=b"payload", can_query=True),
        raw.types.VoipModel(document=raw.types.DocumentEmpty(id=1), version=1),
        raw.types.PageBlockGroup(blocks=[]),
        raw.types.InputFeedEvent(
            peer=raw.types.InputPeerSelf(),
            msg_id=1,
            action="view",
            surface="feed",
        ),
        raw.types.UpdateBotProfileWidget(bot_id=1),
        raw.types.UpdateBotProfileWidgetData(bot_id=1, chat_data="{}"),
        raw.types.UpdateReadFeed(
            filter_id=1,
            max_position=raw.types.FeedPosition(
                date=0, peer=raw.types.PeerUser(user_id=1), id=1
            ),
        ),
        raw.types.WalletStakingInfo(
            apr=1.5, staked=1, available=2, pending_ton=0, round_closes_at=0
        ),
        raw.types.WalletStakingActionDeposit(),
        raw.types.WalletStakingPrepared(destination="EQ", value=1, body=b"body"),
        raw.types.WalletTransactionPeerStaking(
            action=raw.types.WalletStakingActionWithdraw()
        ),
        # additive optional flag bits on live constructors
        raw.types.Dialog(
            peer=raw.types.PeerUser(user_id=1),
            top_message=1,
            read_inbox_max_id=0,
            read_outbox_max_id=0,
            unread_count=0,
            unread_mentions_count=0,
            unread_reactions_count=0,
            unread_poll_votes_count=0,
            notify_settings=raw.types.PeerNotifySettings(),
            spam=True,
        ),
        raw.types.StarGift(
            id=1,
            sticker=raw.types.DocumentEmpty(id=1),
            stars=1,
            convert_stars=1,
            new=True,
        ),
    ],
)
def test_layer_236_wire_roundtrip(value):
    encoded = value.write()
    buffer = BytesIO(encoded)
    decoded = TLObject.read(buffer)
    assert type(decoded) is type(value)
    assert decoded.write() == encoded
    assert buffer.tell() == len(encoded)


@pytest.mark.parametrize(
    "value",
    [
        raw.functions.feed.GetForYou(limit=10),
        raw.functions.feed.GetFeed(
            filter_id=0,
            offset_position=raw.types.FeedPosition(
                date=0, peer=raw.types.PeerUser(user_id=1), id=1
            ),
            add_offset=0,
            hash=0,
            limit=10,
        ),
        raw.functions.feed.GetInterestCategories(hash=0),
        raw.functions.feed.GetSponsoredMessages(),
        raw.functions.feed.ReadFeed(
            filter_id=0,
            max_position=raw.types.FeedPosition(
                date=0, peer=raw.types.PeerUser(user_id=1), id=1
            ),
        ),
        raw.functions.feed.LikePost(peer=raw.types.InputPeerSelf(), msg_id=1),
        raw.functions.feed.DislikePost(peer=raw.types.InputPeerSelf(), msg_id=1),
        raw.functions.feed.SetInterestCategories(category_ids=[1]),
        raw.functions.messages.GetShareTheme(peer=raw.types.InputPeerSelf()),
        raw.functions.messages.ReportNotSpam(peer=raw.types.InputPeerSelf()),
        raw.functions.messages.ReportFeedEvents(events=[]),
        raw.functions.channels.EditChannelNews(
            channel=raw.types.InputChannel(channel_id=1, access_hash=0),
            news=True,
        ),
        raw.functions.payments.GetResaleStarGiftsMerged(
            gift_ids=[], offset="", limit=10
        ),
        raw.functions.wallet.GetStakingInfo(),
        raw.functions.wallet.Stake(amount=1),
        raw.functions.wallet.Unstake(amount=1),
    ],
)
def test_layer_236_function_roundtrip(value):
    encoded = value.write()
    buffer = BytesIO(encoded)
    decoded = TLObject.read(buffer)
    assert type(decoded) is type(value)
    assert decoded.write() == encoded
    assert buffer.tell() == len(encoded)


def test_live_constructor_ids_are_preserved():
    # These constructors were re-hashed upstream, but production at layer 234
    # still sends/returns the previous ids, so they must not change.
    assert raw.types.UserFull.ID == 0xB90C2AFD
    assert raw.types.messages.SponsoredMessages.ID == 0xFFDA656D
    assert raw.types.InputMessageReadMetric.ID == 0x402B4495
    assert raw.functions.channels.JoinChannel.ID == 0x7F6A1E22

    # A constructor's id is a hash of its field list, so Telegram cannot send
    # `bot_profile_widget` under the old id: pinning the live definition is safe
    # and simply ignores the field until production moves to the new id.
    assert "bot_profile_widget" not in raw.types.UserFull.__slots__
    assert "first_after_posts" not in raw.types.messages.SponsoredMessages.__slots__
    assert "recommendation_id" not in raw.types.InputMessageReadMetric.__slots__
    assert "for_news" not in raw.functions.channels.JoinChannel.__slots__


def test_additive_flag_bits_are_merged():
    assert "spam" in raw.types.Dialog.__slots__
    assert "spam" in raw.types.PeerSettings.__slots__
    assert "new" in raw.types.StarGift.__slots__


def test_legacy_methods_are_kept():
    # Still accepted by production at layer 234, even though the preview
    # extract dropped them.
    assert hasattr(raw.functions.messages, "GetFutureChatCreatorAfterLeave")
    assert hasattr(raw.functions.bots, "CheckUsername")
    assert hasattr(raw.functions.bots, "ExportBotToken")


def test_fabricated_settings_rpcs_are_gone():
    # The previous update invented these; production rejects the ids with
    # INPUT_METHOD_INVALID. The real RPC is bots.setBotSettings.
    for name in ("GetMySettings", "SetMySettings", "GetFullInfo"):
        assert not hasattr(raw.functions.bots, name)
    for name in ("BotSettings", "BotFullInfo"):
        assert not hasattr(raw.types.bots, name)
    assert raw.functions.bots.SetBotSettings.ID == 0x7CC0C0CA
