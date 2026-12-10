"""Exercise operator grants through the packaged bot and LNbits' access checks."""

import asyncio
import json
import time
from contextlib import asynccontextmanager
from uuid import uuid4

import httpx
import nostr_sdk as sdk
import pytest
from bolt11 import decode
from fastapi import FastAPI

from nostr_events import pub, signed

BOT_API = "/api/v1/ext/nostrtipbot"
GRANTS = "/api/v1/extension/nostrtipbot/allowed-users"


class RelaySocket:
    def __init__(self):
        self.incoming = asyncio.Queue()
        self.replies = []
        self.processing = False
        self.close_code = None

    async def recv(self):
        # LNbits reads the next frame after the previous callback has finished.
        if self.processing:
            self.incoming.task_done()
        frame = await self.incoming.get()
        self.processing = True
        return frame

    async def send(self, message):
        frame = json.loads(message)
        if frame[0] == "EVENT" and frame[1]["kind"] == 9:
            self.replies.append(frame[1])

    async def close(self, code=1000, reason=""):
        self.close_code = code

    async def command(self, author, room, text):
        event = signed(author, 9, [["a", room]], text, int(time.time()))
        self.incoming.put_nowait(json.dumps(["EVENT", "rooms", event]))
        await asyncio.wait_for(self.incoming.join(), timeout=10)
        (reply,) = self.replies
        self.replies.clear()
        assert any(tag[:2] == ["q", event["id"]] for tag in reply["tags"])
        return reply["content"]


@pytest.fixture
async def operator_api(packaged_extension, wallet_backend, monkeypatch):
    from lnbits.core.crud.extensions import create_installed_extension
    from lnbits.core.models.extensions import InstallableExtension
    from lnbits.core.views.extension_api import extension_router
    from lnbits.core.wasm_ext.api import outbound_websockets
    from lnbits.core.wasm_ext.routes.register import (
        register_wasm_extension,
        unregister_wasm_extension,
    )
    from lnbits.settings import settings

    ext = InstallableExtension.from_wasm_ext_dir(packaged_extension.id)
    assert ext and ext.is_admin_only
    monkeypatch.setattr(settings, "lnbits_admin_only_extensions", set())
    monkeypatch.setattr(settings, "lnbits_installed_extensions_ids", set())
    monkeypatch.setattr(settings, "lnbits_deactivated_extensions", set())
    monkeypatch.setattr(settings, "lnbits_running", True)
    await create_installed_extension(ext)
    app = FastAPI()
    app.include_router(extension_router)
    await register_wasm_extension(app, ext.id)

    sockets = {}

    @asynccontextmanager
    async def connect(url, **options):
        socket = RelaySocket()
        sockets[url] = socket
        try:
            yield socket
        finally:
            await socket.close()

    monkeypatch.setattr(outbound_websockets, "safe_websocket", connect)
    try:
        async with httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url="http://test"
        ) as api:
            yield api, sockets
    finally:
        await outbound_websockets.outbound_websockets.stop(ext.id)
        unregister_wasm_extension(app, ext.id)


@pytest.mark.anyio
async def test_regular_operator_grant_and_revocation(operator_api, monkeypatch):
    from lnbits.core.crud.users import create_account
    from lnbits.core.crud.wallets import get_wallets
    from lnbits.core.models.users import Account
    from lnbits.core.services.payments import update_wallet_balance
    from lnbits.core.services.scheduler import scheduler
    from lnbits.core.wasm_ext.wasm.scheduler import dispatch_wasm_schedule
    from lnbits.helpers import create_access_token
    from lnbits.settings import settings

    api, sockets = operator_api
    admin = Account(id=uuid4().hex, username="admin")
    admin.hash_password(uuid4().hex)
    await create_account(admin)
    monkeypatch.setattr(settings, "lnbits_admin_users", [admin.id])
    first = await create_account(Account(id=uuid4().hex, username="first"))
    second = await create_account(Account(id=uuid4().hex, username="second"))
    assert not first.is_admin and not second.is_admin

    def headers(account):
        token = create_access_token({"sub": account.username, "usr": account.id})
        return {"Authorization": f"Bearer {token}"}

    async def bot(account, method, path, body=None):
        response = await api.request(
            method, BOT_API + path, headers=headers(account), json=body
        )
        response.raise_for_status()
        result = response.json()
        assert result["ok"], result.get("error")
        return result["data"]

    async def dashboard_frame(account):
        return await api.post(
            BOT_API + "/_ui/frame",
            headers=headers(account),
            json={"path": "/ext/nostrtipbot"},
        )

    async def assert_access_denied(account):
        denied = await api.get(BOT_API + "/state", headers=headers(account))
        assert denied.status_code == 403
        assert (await dashboard_frame(account)).status_code == 403

    await assert_access_denied(first)
    grant = {"user": first.username}
    assert (
        await api.put(GRANTS, headers=headers(first), json=grant)
    ).status_code == 403
    for operator in (first, second):
        response = await api.put(
            GRANTS, headers=headers(admin), json={"user": operator.username}
        )
        response.raise_for_status()

    frame = await dashboard_frame(first)
    frame.raise_for_status()
    dashboard = await api.get(frame.json()["frameUrl"], headers=headers(first))
    dashboard.raise_for_status()

    alice, bob = sdk.Keys.generate(), sdk.Keys.generate()
    room = f"34550:{pub(alice)}:tips"
    first_relay, second_relay = "wss://first.example", "wss://second.example"
    for operator, url in ((first, first_relay), (second, second_relay)):
        await bot(operator, "PUT", "/settings", {"relays": [url], "rooms": [room]})
        state = await bot(operator, "POST", "/running", {"running": True})
        assert state["connected"] == [url]
    first_key = (await bot(first, "GET", "/state"))["npub"]
    second_key = (await bot(second, "GET", "/state"))["npub"]
    assert first_key != second_key

    socket = sockets[first_relay]
    invoice = await socket.command(alice, room, "/invoice 21")
    assert decode(invoice).amount_msat == 21_000
    (sender,) = await get_wallets(first.id)
    await update_wallet_balance(sender, 100)
    recipient = bob.public_key().to_bech32()
    assert (
        await socket.command(alice, room, f"nostr:{first_key} /tip {recipient} 9")
        == "Sent 9 sats."
    )
    wallets = await get_wallets(first.id)
    assert len(wallets) == 2
    balances = {w.id: w.balance for w in wallets}
    assert balances.pop(sender.id) == 91
    assert list(balances.values()) == [9]
    assert not await get_wallets(second.id)

    jobs = await scheduler.list_paginated("extension:nostrtipbot", user_id=first.id)
    payment_job = next(job for job in jobs.data if job.handler == "check-payments")
    await dispatch_wasm_schedule(payment_job)

    grants = await api.get(GRANTS, headers=headers(admin))
    grants.raise_for_status()
    reference = next(
        g["reference"] for g in grants.json() if g["label"] == first.username
    )
    revoked = await api.delete(f"{GRANTS}/{reference}", headers=headers(admin))
    revoked.raise_for_status()
    await assert_access_denied(first)
    assert socket.close_code is not None
    with pytest.raises(PermissionError, match="no longer has access"):
        await dispatch_wasm_schedule(payment_job)
    assert (await bot(second, "GET", "/state"))["npub"] == second_key
    remaining_invoice = await sockets[second_relay].command(bob, room, "/invoice 5")
    assert decode(remaining_invoice).amount_msat == 5_000
