"""Payments, gifts and bot business connections. Mutations are single-shot."""
import json
import re
from datetime import timedelta
from types import SimpleNamespace

from . import types
from ._bridge import F, T, date, invoke, send, user, users, write


async def _invoice(client, args):
    prices = [await write(client, p) for p in args["prices"]]
    if not prices or sum(p.amount for p in prices) <= 0:
        raise ValueError("a positive invoice total is required")
    maximum, tips = args.get("max_tip_amount"), args.get("suggested_tip_amounts")
    if tips and (maximum is None or len(tips) > 4 or any(t <= 0 or t > maximum for t in tips)
                 or sorted(set(tips)) != list(tips)):
        raise ValueError("invalid suggested tips")
    period = args.get("subscription_period")
    if isinstance(period, timedelta):
        period = int(period.total_seconds())
    invoice = T.Invoice(currency=args["currency"], prices=prices, subscription_period=period,
        max_tip_amount=maximum, suggested_tip_amounts=(tips or []) if maximum is not None else None,
        name_requested=args["need_name"], phone_requested=args["need_phone_number"],
        email_requested=args["need_email"], shipping_address_requested=args["need_shipping_address"],
        phone_to_provider=args["send_phone_number_to_provider"],
        email_to_provider=args["send_email_to_provider"], flexible=args["is_flexible"])
    photo = None
    if args["photo_url"]:
        attrs = []
        if args["photo_width"] and args["photo_height"]:
            attrs.append(T.DocumentAttributeImageSize(w=args["photo_width"], h=args["photo_height"]))
        photo = T.InputWebDocument(url=args["photo_url"], size=args["photo_size"] or 0,
                                   mime_type="image/jpeg", attributes=attrs)
    payload = args["payload"]
    provider = args["provider_data"] or "{}"
    if isinstance(provider, dict):
        provider = json.dumps(provider, allow_nan=False)
    return T.InputMediaInvoice(title=args["title"], description=args["description"], photo=photo,
        invoice=invoice, payload=payload.encode() if isinstance(payload, str) else payload,
        provider=args["provider_token"], provider_data=T.DataJSON(data=provider),
        start_param=args["start_parameter"])


async def _source(client, chat, mid, link):
    if chat is not None and mid is not None and link is None and mid > 0:
        return T.InputInvoiceMessage(peer=await client.resolve_peer(chat), msg_id=mid)
    if link and chat is None and mid is None:
        match = re.fullmatch(r"(?:(?:https?://)?(?:t\.me|telegram\.me)/(?:invoice/|\$))?([\w-]+)", link)
        if match:
            return T.InputInvoiceSlug(slug=match[1])
    raise ValueError("provide an invoice link or a chat and message ID")


def _balance(result):
    return types.StarAmount(result.balance.amount, result.balance.nanos)


class Business:
    async def answer_pre_checkout_query(self, pre_checkout_query_id, ok, error_message=None):
        if bool(ok) == bool(error_message):
            raise ValueError("provide an error message only when declining")
        return await self.invoke(F.messages.SetBotPrecheckoutResults(
            query_id=int(pre_checkout_query_id), success=ok, error=error_message))

    async def answer_shipping_query(self, shipping_query_id, ok, shipping_options=None, error_message=None):
        if bool(ok) != bool(shipping_options) or bool(ok) == bool(error_message):
            raise ValueError("provide shipping options on success or an error when declining")
        options = [await write(self, o) for o in shipping_options] if ok else None
        return await self.invoke(F.messages.SetBotShippingResults(
            query_id=int(shipping_query_id), shipping_options=options, error=error_message))

    async def create_invoice_link(self, title, description, payload, currency, prices, provider_token=None,
            subscription_period=None, max_tip_amount=None, suggested_tip_amounts=None, start_parameter=None,
            provider_data=None, photo_url=None, photo_size=None, photo_width=None, photo_height=None,
            need_name=None, need_phone_number=None, need_email=None, need_shipping_address=None,
            send_phone_number_to_provider=None, send_email_to_provider=None, is_flexible=None):
        media = await _invoice(self, locals())
        return (await self.invoke(F.payments.ExportInvoice(invoice_media=media))).url

    async def send_invoice(self, chat_id, title, description, payload, currency, prices, message_thread_id=None,
            provider_token=None, max_tip_amount=None, suggested_tip_amounts=None, start_parameter=None,
            provider_data=None, photo_url=None, photo_size=None, photo_width=None, photo_height=None,
            need_name=None, need_phone_number=None, need_email=None, need_shipping_address=None,
            send_phone_number_to_provider=None, send_email_to_provider=None, is_flexible=None,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None,
            paid_message_star_count=None, message_effect_id=None, reply_parameters=None, send_as=None,
            reply_markup=None, caption="", parse_mode=None, caption_entities=None):
        return await send(self, await _invoice(self, locals()), locals())

    async def get_payment_form(self, *, chat_id=None, message_id=None, invoice_link=None):
        source = await _source(self, chat_id, message_id, invoice_link)
        form = await self.invoke(F.payments.GetPaymentForm(invoice=source))
        return types.PaymentForm(form.form_id, form)

    async def send_payment_form(self, *, chat_id=None, message_id=None, invoice_link=None):
        source = await _source(self, chat_id, message_id, invoice_link)
        form = await self.invoke(F.payments.GetPaymentForm(invoice=source))
        if not isinstance(form, (T.payments.PaymentFormStars, T.payments.PaymentFormStarGift)):
            raise ValueError("a Telegram Stars payment form is required")
        result = await self.invoke(F.payments.SendStarsForm(form_id=form.form_id, invoice=source))
        if not isinstance(result, T.payments.PaymentResult):
            return result
        return [media for update in result.updates.updates if isinstance(update, T.UpdateMessageExtendedMedia)
                for media in update.extended_media] or True

    async def refund_star_payment(self, user_id, telegram_payment_charge_id):
        if not telegram_payment_charge_id:
            raise ValueError("payment charge ID is required")
        return bool(await self.invoke(F.payments.RefundStarsCharge(
            user_id=await user(self, user_id), charge_id=telegram_payment_charge_id)))

    async def get_available_gifts(self):
        return (await self.invoke(F.payments.GetStarGifts(hash=0))).gifts

    async def get_business_connection(self, business_connection_id):
        result = await self.invoke(F.account.GetBotBusinessConnection(connection_id=business_connection_id))
        for update in result.updates:
            if isinstance(update, T.UpdateBotBusinessConnect):
                c = update.connection
                if c.connection_id == business_connection_id:
                    account = next((u for u in users(self, result.users) if u.id == c.user_id), None)
                    return SimpleNamespace(id=c.connection_id, user=account, user_chat_id=c.user_id,
                        date=date(c.date), is_enabled=not c.disabled, rights=c.rights, dc_id=c.dc_id)
        raise RuntimeError("business connection not found")

    async def get_owned_star_count(self, user_id=None):
        peer = T.InputPeerSelf() if user_id is None else await self.resolve_peer(user_id)
        return _balance(await self.invoke(F.payments.GetStarsStatus(peer=peer)))

    async def get_business_account_star_balance(self, business_connection_id):
        if not business_connection_id:
            raise ValueError("business connection ID required")
        c = await self.get_business_connection(business_connection_id)
        query = F.payments.GetStarsStatus(peer=await self.resolve_peer(c.user_chat_id))
        return _balance(await invoke(self, query, business_connection_id))

    async def get_business_chat_links(self):
        return (await self.invoke(F.account.GetBusinessChatLinks())).links

    async def get_collectible_item_info(self, username=None, phone_number=None):
        if bool(username) == bool(phone_number):
            raise ValueError("provide either username or phone_number")
        item = T.InputCollectibleUsername(username=username) if username else T.InputCollectiblePhone(phone=phone_number)
        return await self.invoke(F.fragment.GetCollectibleInfo(collectible=item))

    async def apply_gift_code(self, link):
        match = re.fullmatch(r"(?:(?:https?://)?(?:www\.)?t(?:elegram)?\.(?:org|me|dog)/(?:giftcode/|\+))?([\w-]+)", link)
        if not match:
            raise ValueError("invalid gift code")
        await self.invoke(F.payments.ApplyGiftCode(slug=match[1]))
        return True

    async def delete_star_gift(self, stargift):
        return await self.invoke(F.payments.DeleteStarGift(stargift=await write(self, stargift)))

    async def deposit_star_gift(self, slug, chat_id, hide_sender=False):
        r = await self.invoke(F.payments.DepositStarGift(slug=slug, peer=await self.resolve_peer(chat_id),
                                                         hide_sender=hide_sender))
        return types.StarGiftDepositPayload(r.nft_address, r.payload, r.amount)

    async def display_star_gift(self, slug, chat_id=None):
        peer = await self.resolve_peer(chat_id) if chat_id is not None else None
        return await self.invoke(F.payments.DisplayStarGift(peer=peer, slug=slug))

    async def withdraw_star_gift(self, stargift, tmp_password, keep_on_profile=False):
        return await self.invoke(F.payments.WithdrawStarGift(stargift=await write(self, stargift),
            tmp_password=tmp_password, keep_on_profile=keep_on_profile))

    async def request_recurring_payment(self, user_id, recurring_init_charge, invoice_media):
        media = await write(self, invoice_media, chat_id=user_id)
        if isinstance(media, tuple):
            media = media[0]
        if not isinstance(media, T.InputMediaInvoice):
            raise TypeError("invoice media required")
        await self.invoke(F.payments.RequestRecurringPayment(user_id=await user(self, user_id),
            recurring_init_charge=recurring_init_charge, invoice_media=media))
        return True
