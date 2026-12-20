import pytest

from pyrogram import Client, raw


def _make_client(name="latest_methods"):
    client = Client(name, api_id=1, api_hash="test", in_memory=True)
    calls = []

    async def fake_invoke(query, **kwargs):
        calls.append(query)
        return True

    async def fake_resolve_peer(chat_id):
        if chat_id == "user":
            return raw.types.InputPeerUser(user_id=10, access_hash=20)
        return raw.types.InputPeerChannel(channel_id=100, access_hash=200)

    client.invoke = fake_invoke
    client.resolve_peer = fake_resolve_peer
    return client, calls


@pytest.mark.asyncio
async def test_feed_methods_dispatch_expected_raw_rpcs():
    client, calls = _make_client("feed_methods")
    try:
        await client.get_feed_settings()
        await client.set_feed_selected_tab(True)
        await client.set_feed_expanded_view(False)
        await client.get_hidden_feed_channels(offset="abc", limit=25, query="news")
        await client.set_feed_channel_hidden(-100100, True)
        await client.like_feed_post(-100100, 42)
        await client.dislike_feed_post(-100100, 43)
        await client.get_feed_interest_categories(hash=7)
        await client.set_feed_interest_categories([1, 2, 3])

        assert isinstance(calls[0], raw.functions.feed.GetSettings)
        assert isinstance(calls[1], raw.functions.feed.SetSelectedTab)
        assert calls[1].open_added is True
        assert isinstance(calls[2], raw.functions.feed.SetExpandedView)
        assert calls[2].expanded_view is False
        assert isinstance(calls[3], raw.functions.feed.GetHiddenChannels)
        assert (calls[3].offset, calls[3].limit, calls[3].query) == ("abc", 25, "news")
        assert isinstance(calls[4], raw.functions.feed.SetChannelHidden)
        assert calls[4].channel.channel_id == 100 and calls[4].hidden is True
        assert isinstance(calls[5], raw.functions.feed.LikePost)
        assert calls[5].msg_id == 42
        assert isinstance(calls[6], raw.functions.feed.DislikePost)
        assert calls[6].msg_id == 43
        assert isinstance(calls[7], raw.functions.feed.GetInterestCategories)
        assert calls[7].hash == 7
        assert isinstance(calls[8], raw.functions.feed.SetInterestCategories)
        assert calls[8].category_ids == [1, 2, 3]
    finally:
        client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_channel_only_methods_validate_peer_type():
    client, _ = _make_client("peer_validation")
    try:
        with pytest.raises(ValueError, match="Expected a channel peer"):
            await client.set_feed_channel_hidden("user", True)
        with pytest.raises(ValueError, match="Expected a channel peer"):
            await client.edit_channel_news("user", True)
    finally:
        client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_messages_chats_and_sim_bind_methods():
    client, calls = _make_client("misc_latest")
    try:
        await client.report_not_spam("user")
        await client.edit_channel_news(-100100, True)
        await client.get_sim_bind_state()
        sim = raw.types.InputSimInfo(carrier="Example", subscription_id=1)
        await client.report_sim_state(sim_present=True, sim_changed=False, sim=sim)

        assert isinstance(calls[0], raw.functions.messages.ReportNotSpam)
        assert isinstance(calls[0].peer, raw.types.InputPeerUser)
        assert isinstance(calls[1], raw.functions.channels.EditChannelNews)
        assert calls[1].channel.channel_id == 100 and calls[1].news is True
        assert isinstance(calls[2], raw.functions.account.GetSimBindState)
        assert isinstance(calls[3], raw.functions.account.ReportSimState)
        assert calls[3].sim_present is True
        assert calls[3].sim_changed is False
        assert calls[3].sim is sim
    finally:
        client.executor.shutdown(wait=True)


def test_client_un_docu_gnihts_default_is_not_shared():
    c1 = Client("c1", api_id=1, api_hash="test", in_memory=True)
    c2 = Client("c2", api_id=1, api_hash="test", in_memory=True)
    try:
        c1._un_docu_gnihts.append("x")
        assert c2._un_docu_gnihts == []
    finally:
        c1.executor.shutdown(wait=True)
        c2.executor.shutdown(wait=True)
