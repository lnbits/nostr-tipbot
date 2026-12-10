"""Isolate the packaged WASM and LNbits databases for component tests."""

import json
import os
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(
    os.environ.get("NOSTRTIPBOT_PACKAGE_ROOT", Path(__file__).resolve().parents[2])
)


@pytest.fixture
def anyio_backend():
    return "asyncio"


@pytest.fixture
async def packaged_extension(tmp_path, monkeypatch):
    # Set these before the first LNbits import creates any database or instance keys.
    monkeypatch.setenv("LNBITS_DATA_FOLDER", str(tmp_path))
    monkeypatch.setenv("LNBITS_DATABASE_URL", "")
    import lnbits.db as db
    from lnbits.core.wasm_ext.api.permissions import validate_wasm_extension_permissions
    from lnbits.core.wasm_ext.storage.crud import _run_storage_migration
    from lnbits.core.wasm_ext.wasm.loader import load_wasm_extension
    from lnbits.settings import settings

    monkeypatch.setattr(db, "DB_TYPE", db.SQLITE)
    monkeypatch.setattr(settings, "lnbits_database_url", None)
    monkeypatch.setattr(settings, "lnbits_data_folder", str(tmp_path))
    monkeypatch.setattr(settings, "lnbits_allowed_currencies", ["USD", "EUR"])
    extensions = tmp_path / "extensions"
    extensions.mkdir()
    (extensions / "nostrtipbot").symlink_to(ROOT, target_is_directory=True)
    monkeypatch.setattr(settings, "lnbits_wasm_extensions_path", str(extensions))
    async with db.Database("ext_nostrtipbot").connect() as conn:
        for migration in sorted((ROOT / "storage/migrations").glob("*.json")):
            await _run_storage_migration(conn, migration)
    ext = load_wasm_extension("nostrtipbot", ROOT)
    raw_config = json.loads((ROOT / "config.json").read_text())
    assert raw_config["admin_only"] is True
    assert ext.config.events.on_websocket == "relay-event"
    assert "websocket.connect" in {perm.id for perm in ext.config.permissions}
    info = SimpleNamespace(id="nostrtipbot", is_admin_only=raw_config["admin_only"])
    validate_wasm_extension_permissions(info, ext.config.permissions, ext.config)
    info.is_admin_only = False
    with pytest.raises(ValueError, match="admin-only"):
        validate_wasm_extension_permissions(info, ext.config.permissions, ext.config)
    return ext


@pytest.fixture
async def wallet_backend(packaged_extension, monkeypatch):
    from lnbits.core.db import db as core_db
    from lnbits.core.helpers import migrate_databases
    from lnbits.db import Database
    from lnbits.utils.cache import Cache
    from lnbits.wallets.fake import FakeWallet

    database = Database("database")
    monkeypatch.setattr(core_db, "engine", database.engine)
    monkeypatch.setattr(core_db, "lock", database.lock)
    rates = Cache()
    rates.set("btc-price-USD", 100_000, expiry=3600)
    monkeypatch.setattr("lnbits.utils.exchange_rates.cache", rates)
    backend = FakeWallet()
    monkeypatch.setattr(
        "lnbits.core.services.payments.get_funding_source", lambda: backend
    )
    await migrate_databases()
    try:
        yield backend
    finally:
        await database.engine.dispose()
