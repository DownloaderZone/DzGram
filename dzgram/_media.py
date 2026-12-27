"""Legacy media inputs. Regular path uploads use the pooled Rust uploader."""
import asyncio
import hashlib
import inspect
import mimetypes
import os
from contextlib import nullcontext
from pathlib import Path

from . import FileId, Message, raw, types
from ._bridge import (F, T, channel, formatted, inline_id, invoke, many, message,
                      random_id, send, sending, timestamp, updated, user, write)

PART = 512 * 1024


class StopTransmission(Exception):
    """Raised from a progress callback to stop a transfer."""


def _file_id(item):
    if isinstance(item, FileId):
        return item
    return FileId.decode(getattr(item, "file_id", item))


def _reference(item, photo=False):
    if isinstance(item, (T.InputPhoto, T.InputDocument)):
        return item
    if isinstance(item, (T.Photo, T.Document)):
        mid = item.id
    else:
        item = _file_id(item)
        if item.media_id is None or (item.file_type in (1, 2, 11, 12)) != photo:
            raise ValueError("unexpected cached media type")
        mid = item.media_id
    cls = T.InputPhoto if photo else T.InputDocument
    return cls(id=mid, access_hash=item.access_hash, file_reference=item.file_reference)


def cached(item):
    if isinstance(item, T.MessageMediaPhoto):
        return T.InputMediaPhoto(id=_reference(item.photo, True), spoiler=item.spoiler)
    if isinstance(item, T.MessageMediaDocument):
        return T.InputMediaDocument(id=_reference(item.document), spoiler=item.spoiler)
    raise ValueError("expected photo or document")


async def prepare(client, source, kind=None, options=None):
    if getattr(source, "_result", None) == "InputMedia":
        return source
    opts = options or {}
    if isinstance(source, types.InputMedia):
        kind, opts, source = getattr(source, "kind", None), {**vars(source), **opts}, source.media
        if getattr(source, "_result", None) == "InputMedia":
            return source
    if kind is None:
        result = await write(client, source)
        return result[0] if isinstance(result, tuple) else result
    photo = kind == "photo"
    flags = dict(spoiler=opts.get("has_spoiler"), ttl_seconds=2147483647 if opts.get("view_once") else opts.get("ttl_seconds"))
    if not photo:
        cover = opts.get("video_cover") or opts.get("cover")
        if cover is not None:
            img = await prepare(client, cover, "photo")
            if not isinstance(img, T.InputMediaPhoto):
                img = cached(await client.invoke(F.messages.UploadMedia(peer=await client.resolve_peer(opts["chat_id"]), media=img)))
            flags["video_cover"] = img.id
        flags["video_timestamp"] = opts.get("start_timestamp")
    if isinstance(source, str) and source.startswith(("https://", "http://")):
        cls = T.InputMediaPhotoExternal if photo else T.InputMediaDocumentExternal
        return cls(url=source, **flags)
    if isinstance(source, FileId) or (isinstance(source, str) and not os.path.isfile(source)):
        cls = T.InputMediaPhoto if photo else T.InputMediaDocument
        return cls(id=_reference(source, photo), **flags)
    if isinstance(source, (T.InputFile, T.InputFileBig)):
        upload = source
    else:
        upload = await client.save_file(source, progress=opts.get("progress"), progress_args=opts.get("progress_args", ()))
    if upload is None:
        raise StopTransmission()
    if photo:
        return T.InputMediaUploadedPhoto(file=upload, **flags)
    name = opts.get("file_name") or upload.name
    attrs = [T.DocumentAttributeFilename(file_name=name)]
    if kind in ("video", "video_note", "animation"):
        attrs.append(T.DocumentAttributeVideo(duration=opts.get("duration", 0), w=opts.get("width", opts.get("length", 0)),
            h=opts.get("height", opts.get("length", 0)), round_message=kind == "video_note",
            supports_streaming=opts.get("supports_streaming", True), nosound=kind == "animation"))
        if kind == "animation":
            attrs.append(T.DocumentAttributeAnimated())
    elif kind in ("audio", "voice"):
        attrs.append(T.DocumentAttributeAudio(duration=opts.get("duration", 0), title=opts.get("title"),
            performer=opts.get("performer"), voice=kind == "voice", waveform=opts.get("waveform")))
    elif kind == "sticker":
        attrs.append(T.DocumentAttributeSticker(alt=opts.get("emoji") or "", stickerset=T.InputStickerSetEmpty()))
    mime = opts.get("mime_type") or mimetypes.guess_type(name)[0] or {
        "video": "video/mp4", "video_note": "video/mp4", "animation": "video/mp4",
        "audio": "audio/mpeg", "voice": "audio/ogg", "sticker": "image/webp"}.get(kind, "application/octet-stream")
    thumb = opts.get("thumb") or opts.get("thumbnail")
    if thumb is not None and not isinstance(thumb, (T.InputFile, T.InputFileBig)):
        thumb = await client.save_file(thumb)
    force = opts.get("force_document")
    return T.InputMediaUploadedDocument(file=upload, mime_type=mime, attributes=attrs, thumb=thumb,
        force_file=opts.get("disable_content_type_detection") if force is None else force, **flags)


async def _send(client, kind, args):
    try:
        media = await prepare(client, args[kind], kind, args)
    except StopTransmission:
        return None
    result = await send(client, media, args)
    if args.get("unsave") and isinstance(result, Message):
        await client.invoke(F.messages.SaveGif(id=_reference(result._media.document), unsave=True))
    return result


async def _album(client, args, items):
    if not 2 <= len(items) <= 10:
        raise ValueError("media groups require 2 to 10 items")
    params = await sending(client, args)
    entries = []
    for item in items:
        media = await prepare(client, item, options={"chat_id": args["chat_id"]})
        if not isinstance(media, (T.InputMediaPhoto, T.InputMediaDocument)):
            media = cached(await client.invoke(F.messages.UploadMedia(peer=params["peer"], media=media,
                           business_connection_id=args.get("business_connection_id"))))
        text = await formatted(client, getattr(item, "caption", "") or "", getattr(item, "parse_mode", None),
                               getattr(item, "caption_entities", None))
        entries.append(T.InputSingleMedia(media=media, random_id=random_id(), message=text.text, entities=text.entities))
    r = await invoke(client, F.messages.SendMultiMedia(**params, multi_media=entries), args.get("business_connection_id"))
    return [message(client, u.message) for u in r.updates if isinstance(u, (
        T.UpdateNewMessage, T.UpdateNewChannelMessage, T.UpdateNewScheduledMessage, T.UpdateBotNewBusinessMessage))]


async def _photo(client, photo, video, start):
    if photo is None and video is None:
        raise ValueError("provide a photo or video")
    return dict(file=await client.save_file(photo) if photo is not None else None,
                video=await client.save_file(video) if video is not None else None, video_start_ts=start)


class Media:
    def stop_transmission(self):
        raise StopTransmission()

    async def save_file(self, path, file_id=None, file_part=0, progress=None, progress_args=()):
        local = isinstance(path, (str, os.PathLike))
        if local and file_id is None and progress is None and file_part == 0:
            return await self._upload(path)
        with (open(path, "rb") if local else nullcontext(path)) as stream:
            size = await asyncio.to_thread(stream.seek, 0, 2)
            count = (size + PART - 1) // PART
            if not 1 <= count <= 8000 or not 0 <= file_part < count or (file_part and file_id is None):
                raise ValueError("invalid file size or part")
            name = Path(getattr(stream, "name", None) or "file").name
            big, key = size > 10 << 20, file_id if file_id is not None else random_id()
            digest = hashlib.md5(usedforsecurity=False)
            await asyncio.to_thread(stream.seek, file_part * PART)
            for index in range(file_part, count):
                data = await asyncio.to_thread(stream.read, min(PART, size - index * PART))
                if len(data) != min(PART, size - index * PART):
                    raise IOError("incomplete upload source")
                params = dict(file_id=key, file_part=index, bytes=data)
                if big:
                    query = F.upload.SaveBigFilePart(**params, file_total_parts=count)
                else:
                    digest.update(data)
                    query = F.upload.SaveFilePart(**params)
                if not await self.invoke(query):
                    raise IOError("Telegram declined a file part")
                if file_id is not None:
                    return None
                if progress is not None:
                    try:
                        result = progress(min(size, (index + 1) * PART), size, *progress_args)
                        if inspect.isawaitable(result):
                            await result
                    except StopTransmission:
                        return None
            if big:
                return T.InputFileBig(id=key, parts=count, name=name)
            return T.InputFile(id=key, parts=count, name=name, md5_checksum=digest.hexdigest())

    async def stream_media(self, message, limit=0, offset=0):
        media = message._media if isinstance(message, Message) else message
        photo = isinstance(media, (T.MessageMediaPhoto, T.Photo))
        item = getattr(media, "photo", None) or getattr(media, "document", None) or media
        size, thumb = getattr(item, "size", getattr(media, "file_size", None)), ""
        if isinstance(item, T.Photo):
            variants = [v for v in item.sizes if isinstance(v, (T.PhotoSize, T.PhotoSizeProgressive))]
            if not variants:
                raise ValueError("missing photo size")
            variant = variants[-1]
            thumb = variant.type
            size = variant.sizes[-1] if isinstance(variant, T.PhotoSizeProgressive) else variant.size
        elif not isinstance(item, T.Document):
            item = _file_id(item)
            photo = item.file_type in (2, 11, 12)
            thumb = "y" if photo else ""
        ref = _reference(item, photo)
        cls = T.InputPhotoFileLocation if photo else T.InputDocumentFileLocation
        location = raw._encode(cls(id=ref.id, file_reference=ref.file_reference,
                                   access_hash=ref.access_hash, thumb_size=thumb))
        if offset < 0 and not size:
            raise ValueError("negative offset requires known size")
        if size and not 0 < size <= 1 << 32:
            raise ValueError("invalid media size")
        chunks = (size + (1 << 20) - 1) >> 20 if size else 4096
        if offset < 0:
            offset += chunks
        if offset < 0 or limit < 0:
            raise ValueError("invalid media range")
        for index in range(offset, min(chunks, offset + (limit or chunks))):
            data = await self._stream_part(item.dc_id, location, index)
            if size and len(data) != min(1 << 20, size - (index << 20)):
                raise IOError("incomplete file part")
            if data:
                yield data
            if len(data) < 1 << 20:
                break

    async def send_animation(self, chat_id, animation, caption="", parse_mode=None, caption_entities=None,
            show_caption_above_media=None, unsave=False, has_spoiler=None, duration=0, width=0, height=0,
            thumb=None, file_name=None, disable_notification=None, reply_parameters=None, message_thread_id=None,
            business_connection_id=None, send_as=None, message_effect_id=None, schedule_date=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None, ttl_seconds=None,
            reply_markup=None, reply_to_message_id=None, progress=None, progress_args=()):
        return await _send(self, "animation", locals())

    async def send_audio(self, chat_id, audio, caption="", parse_mode=None, caption_entities=None, duration=0,
            performer=None, title=None, thumb=None, file_name=None, disable_notification=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, message_effect_id=None,
            schedule_date=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            reply_markup=None, reply_to_message_id=None, progress=None, progress_args=()):
        return await _send(self, "audio", locals())

    async def send_video(self, chat_id, video, caption="", parse_mode=None, caption_entities=None,
            show_caption_above_media=None, duration=0, width=0, height=0, thumb=None, cover=None,
            start_timestamp=None, has_spoiler=None, supports_streaming=True, disable_notification=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None, message_thread_id=None,
            business_connection_id=None, send_as=None, message_effect_id=None, reply_parameters=None,
            reply_markup=None, ttl_seconds=None, view_once=None, file_name=None, mime_type=None,
            schedule_date=None, reply_to_message_id=None, progress=None, progress_args=(), video_cover=None):
        return await _send(self, "video", locals())

    async def send_video_note(self, chat_id, video_note, duration=0, length=1, thumb=None,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            message_thread_id=None, business_connection_id=None, send_as=None, message_effect_id=None,
            reply_parameters=None, reply_markup=None, caption="", parse_mode=None, caption_entities=None,
            schedule_date=None, ttl_seconds=None, view_once=None, reply_to_message_id=None, progress=None, progress_args=()):
        return await _send(self, "video_note", locals())

    async def send_voice(self, chat_id, voice, caption="", parse_mode=None, caption_entities=None, duration=0,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            message_thread_id=None, business_connection_id=None, send_as=None, message_effect_id=None,
            reply_parameters=None, reply_markup=None, schedule_date=None, ttl_seconds=None, view_once=None,
            waveform=None, reply_to_message_id=None, progress=None, progress_args=()):
        return await _send(self, "voice", locals())

    async def send_sticker(self, chat_id, sticker, caption="", parse_mode=None, caption_entities=None, emoji=None,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            message_thread_id=None, business_connection_id=None, send_as=None, message_effect_id=None,
            reply_parameters=None, reply_markup=None, schedule_date=None, reply_to_message_id=None,
            progress=None, progress_args=()):
        return await _send(self, "sticker", locals())

    async def send_media_group(self, chat_id, media, disable_notification=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, schedule_date=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None, message_effect_id=None,
            reply_to_message_id=None):
        return await _album(self, locals(), media)

    async def copy_media_group(self, chat_id, from_chat_id, message_id, captions=None, disable_notification=None,
            reply_parameters=None, message_thread_id=None, send_as=None, schedule_date=None, protect_content=None,
            allow_paid_broadcast=None, paid_message_star_count=None, message_effect_id=None, reply_to_message_id=None):
        source = await self.get_media_group(from_chat_id, message_id)
        values = many(captions) if captions is not None else []
        items = []
        for i, original in enumerate(source):
            media = cached(original._media)
            caption = values[i] if i < len(values) else None
            items.append(types.InputMedia(media, caption=original.text if caption is None else caption))
        return await _album(self, locals(), items)

    async def send_paid_media(self, chat_id, star_count, media, payload=None, caption="", parse_mode=None,
            caption_entities=None, show_caption_above_media=None, disable_notification=None, protect_content=None,
            allow_paid_broadcast=None, paid_message_star_count=None, reply_parameters=None, business_connection_id=None,
            send_as=None, reply_markup=None, schedule_date=None):
        if not 1 <= len(media) <= 10 or star_count <= 0:
            raise ValueError("invalid paid media")
        items = [await prepare(self, item, options={"chat_id": chat_id}) for item in media]
        return await send(self, T.InputMediaPaidMedia(stars_amount=star_count, extended_media=items, payload=payload), locals())

    async def edit_cached_media(self, chat_id, message_id, file_id, caption="", parse_mode=None,
            caption_entities=None, show_caption_above_media=None, schedule_date=None, has_spoiler=None,
            reply_markup=None, business_connection_id=None):
        cls = types.InputMediaPhoto if _file_id(file_id).file_type in (2, 11, 12) else types.InputMediaDocument
        media = cls(file_id, caption=caption, parse_mode=parse_mode, caption_entities=caption_entities,
                    show_caption_above_media=show_caption_above_media, has_spoiler=has_spoiler)
        return await self.edit_message_media(chat_id, message_id, media, reply_markup, schedule_date, business_connection_id)

    async def edit_message_media(self, chat_id, message_id, media, reply_markup=None, schedule_date=None,
                                 business_connection_id=None):
        text = await formatted(self, getattr(media, "caption", "") or "", getattr(media, "parse_mode", None),
                               getattr(media, "caption_entities", None))
        query = F.messages.EditMessage(peer=await self.resolve_peer(chat_id), id=message_id,
            media=await prepare(self, media, options={"chat_id": chat_id}), message=text.text,
            entities=text.entities, reply_markup=await write(self, reply_markup),
            invert_media=getattr(media, "show_caption_above_media", None), schedule_date=timestamp(schedule_date))
        return updated(self, await invoke(self, query, business_connection_id))

    async def edit_inline_media(self, inline_message_id, media, reply_markup=None):
        text = await formatted(self, getattr(media, "caption", "") or "", getattr(media, "parse_mode", None),
                               getattr(media, "caption_entities", None))
        return await self.invoke(F.messages.EditInlineBotMessage(id=inline_id(inline_message_id),
            media=await prepare(self, media), message=text.text, entities=text.entities,
            reply_markup=await write(self, reply_markup), invert_media=getattr(media, "show_caption_above_media", None)))

    async def set_chat_photo(self, chat_id, *, photo=None, video=None, photo_frame_start_timestamp=None):
        peer = await self.resolve_peer(chat_id)
        if isinstance(photo, str) and not os.path.isfile(photo) and video is None:
            item = T.InputChatPhoto(id=_reference(photo, True))
        else:
            item = T.InputChatUploadedPhoto(**await _photo(self, photo, video, photo_frame_start_timestamp))
        if isinstance(peer, T.InputPeerChat):
            await self.invoke(F.messages.EditChatPhoto(chat_id=peer.chat_id, photo=item))
        else:
            await self.invoke(F.channels.EditPhoto(channel=channel(peer), photo=item))
        return True

    async def set_profile_photo(self, *, photo=None, video=None, public=False, for_my_bot=None,
                                photo_frame_start_timestamp=None):
        bot = await user(self, for_my_bot) if for_my_bot is not None else None
        return bool(await self.invoke(F.photos.UploadProfilePhoto(fallback=public, bot=bot,
            **await _photo(self, photo, video, photo_frame_start_timestamp))))

    async def delete_profile_photos(self, photo_ids=None, public=False, for_my_bot=None):
        if photo_ids is None:
            bot = await user(self, for_my_bot) if for_my_bot is not None else None
            return bool(await self.invoke(F.photos.UpdateProfilePhoto(fallback=public, bot=bot, id=T.InputPhotoEmpty())))
        return bool(await self.invoke(F.photos.DeletePhotos(id=[_reference(p, True) for p in many(photo_ids)])))

    async def get_chat_photos_count(self, chat_id):
        peer = await self.resolve_peer(chat_id)
        if isinstance(peer, (T.InputPeerChat, T.InputPeerChannel)):
            return (await self.invoke(F.messages.GetSearchCounters(peer=peer,
                filters=[T.InputMessagesFilterChatPhotos()])))[0].count
        r = await self.invoke(F.photos.GetUserPhotos(user_id=await user(self, chat_id), offset=0, max_id=0, limit=1))
        return getattr(r, "count", len(r.photos))

    async def get_chat_photos(self, chat_id, limit=0):
        peer = await self.resolve_peer(chat_id)
        group = isinstance(peer, (T.InputPeerChat, T.InputPeerChannel))
        target = None if group else await user(self, chat_id)
        left, offset = abs(limit) or 2**31 - 1, 0
        while left:
            if group:
                r = await self.invoke(F.messages.Search(peer=peer, q="", filter=T.InputMessagesFilterChatPhotos(),
                    min_date=0, max_date=0, offset_id=offset, add_offset=0, limit=min(100, left), max_id=0, min_id=0, hash=0))
                if not r.messages or offset == r.messages[-1].id:
                    return
                offset = r.messages[-1].id
                rows = [m.action.photo for m in r.messages if isinstance(getattr(m, "action", None), T.MessageActionChatEditPhoto)]
            else:
                r = await self.invoke(F.photos.GetUserPhotos(user_id=target, offset=offset, max_id=0, limit=min(100, left)))
                rows = r.photos
                offset += len(rows)
            for row in rows[:left]:
                yield row
                left -= 1
            if not group and (not rows or offset >= getattr(r, "count", offset)):
                return

    async def get_chat_audios_count(self, chat_id):
        return (await self.invoke(F.users.GetSavedMusic(id=await user(self, chat_id), offset=0, limit=1, hash=0))).count

    async def get_chat_audios(self, chat_id, offset=0, limit=0):
        target, left = await user(self, chat_id), abs(limit) or 2**31 - 1
        while left:
            page = await self.invoke(F.users.GetSavedMusic(id=target, offset=offset, limit=min(100, left), hash=0))
            for doc in page.documents[:left]:
                yield doc
                left -= 1
            offset += len(page.documents)
            if not page.documents or offset >= page.count:
                return

    async def add_profile_audio(self, audio):
        return await self.invoke(F.account.SaveMusic(id=_reference(audio)))

    async def remove_profile_audio(self, audio):
        return await self.invoke(F.account.SaveMusic(id=_reference(audio), unsave=True))

    async def set_profile_audio_position(self, file_id, after_file_id=None):
        return await self.invoke(F.account.SaveMusic(id=_reference(file_id),
            after_id=_reference(after_file_id) if after_file_id is not None else None))
