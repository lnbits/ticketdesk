"""Exercise the actual LNbits extension manager in a disposable FakeWallet server."""

import asyncio
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import time
from types import SimpleNamespace
import sys
import tempfile
from zipfile import ZipFile
from unittest.mock import patch
import httpx
import uvicorn

ROOT = Path(__file__).resolve().parents[1]
CORE = Path(os.environ["LNBITS_CORE_PATH"]).resolve()
CONFIG = json.loads((ROOT / "config.json").read_text())
EXT, VERSION = (CONFIG["id"], CONFIG["version"])
ZIP = ROOT / "dist" / f"{EXT}-{VERSION}.zip"
REGISTRY = "https://raw.githubusercontent.com/lnbits/lnbits-extensions-wasm/main/extensions-dev.json"
PUBLISHED = False
SOURCE = REGISTRY if PUBLISHED else "https://fixtures.invalid/extensions-dev.json"
ORIGINAL = None
ORIGINAL_MANIFEST = "https://fixtures.invalid/python.json"


def local_artifacts():
    """Only substitute external fixture bytes. The installer checks the digest."""
    from lnbits.core.models import extensions
    from wasmtime import Engine
    from wasmtime.component import Component

    with ZipFile(ZIP) as archive:
        engine = Engine()
        module = Component(engine, archive.read(f"{EXT}/" + CONFIG["wasm"]["module"]))
        exports = module.type.exports(engine)
        for export in CONFIG["wasm"]["exports"]:
            assert export["name"] in exports, export
    archive_url = f"https://fixtures.invalid/{ZIP.name}"
    details_url = "https://fixtures.invalid/config.json"
    release = dict(
        CONFIG,
        archive=archive_url,
        details_link=details_url,
        hash=hashlib.sha256(ZIP.read_bytes()).hexdigest(),
        repo=f"https://github.com/lnbits/{EXT}",
    )
    metadata = {SOURCE: {"extensions": [release]}, details_url: CONFIG}
    archives = {archive_url: ZIP}

    async def fetch(url, error_msg):
        return metadata[url]

    async def download(url, save_path):
        save_path.write_bytes(archives[url].read_bytes())

    extensions.extension_metadata_get = fetch
    extensions.download_url_async = download


async def run_tests(base):
    manager = "/api/v1/extension"
    endpoint = f"{manager}/{EXT}"
    async with httpx.AsyncClient(base_url=base, timeout=90, trust_env=False) as api:
        password = secrets.token_hex(18)
        login = await api.put(
            "/api/v1/auth/first_install",
            json={
                "username": "extension_admin",
                "password": password,
                "password_repeat": password,
                "first_install_token": "",
            },
        )
        token = login.raise_for_status().json()["access_token"]
        api.headers["Authorization"] = f"Bearer {token}"
        releases = (await api.get(endpoint + "/releases")).raise_for_status().json()
        matches = [
            r
            for r in releases
            if r["version"] == VERSION and r["source_repo"] == SOURCE
        ]
        assert len(matches) == 1, releases
        release = matches[0]
        assert release["hash"] == hashlib.sha256(ZIP.read_bytes()).hexdigest()
        assert {p["id"] for p in release["permissions"]} == {
            p["id"] for p in CONFIG["permissions"]
        }
        response = await api.post(
            manager,
            json={
                "ext_id": EXT,
                "archive": release["archive"],
                "source_repo": SOURCE,
                "version": VERSION,
                "permissions": release["permissions"],
            },
        )
        if response.is_error:
            raise RuntimeError(
                f"Install failed ({response.status_code}) {response.text[:400]}"
            )
        for action in ("deactivate", "activate", "enable"):
            result = await api.put(f"{endpoint}/{action}")
            assert result.raise_for_status().json()["success"], action
        print("Verified installation, permissions and reactivation", EXT, flush=True)
        url = "/api/v1/ext/" + EXT
        wallet = (
            (await api.post("/api/v1/wallet", json={"name": "Test"}))
            .raise_for_status()
            .json()
        )

        async def call(method, route, payload=None):
            result = await api.request(method, url + route, json=payload)
            if result.is_error:
                raise RuntimeError(
                    f"{EXT} {route}: {result.status_code} {result.text[:300]}"
                )
            return result.json()

        board = await call("GET", "/dashboard")
        assert "entries" in board, board
        data = dict(
            action="create",
            title="Fixture",
            wallet=wallet["id"],
            origin=base,
            description="Test",
            email=True,
            nostr=True,
            waves=[
                dict(
                    title="Standard",
                    currency="SAT",
                    capacity=5,
                    price=10,
                    closes=int(time.time()) + 86400,
                ),
                dict(
                    title="Early",
                    currency="USD",
                    capacity=1,
                    price=0.1,
                    closes=int(time.time()) + 86400,
                ),
            ],
            promos=[dict(code="FREE", percent=100), dict(code="HALF", percent=50)],
        )
        entry = await call("POST", "/manage", data)
        assert entry["active"], entry
        path = "/view/" + entry["id"]
        shown = await call("GET", path)
        assert (
            "wallet" not in shown and "secret" not in shown and ("k1" not in shown)
        ), shown
        assert "promos" not in shown and "scanner" not in shown
        submit = "/submit/" + entry["id"]
        guest = dict(
            name="Test guest", email="a@example.org", wave=entry["waves"][0]["id"]
        )

        async def rejected(route, payload):
            result = await api.post(url + route, json=payload)
            assert result.status_code == 400, result.status_code

        await rejected(submit, dict(guest, promo="unknown"))
        await rejected(submit, dict(guest, method="onchain"))
        await rejected(submit, dict(guest, method="fiat"))
        sale = await call(
            "POST",
            "/submit/" + entry["id"],
            dict(
                wave=guest["wave"],
                refund="refund@example.org",
                name="buyer",
                email="a@example.org",
                sats=10,
            ),
        )
        assert sale["pr"], sale
        status = await call("GET", "/receipt/" + sale["id"])
        assert status["status"] == "pending", status
        payer = (
            (await api.post("/api/v1/wallet", json={"name": "Payer"}))
            .raise_for_status()
            .json()
        )
        (
            await api.put(
                "/users/api/v1/balance", json={"id": payer["id"], "amount": 5000}
            )
        ).raise_for_status()
        async with httpx.AsyncClient(
            base_url=base,
            headers={"X-Api-Key": payer["adminkey"]},
            trust_env=False,
            timeout=30,
        ) as buyer:
            (
                await buyer.post(
                    "/api/v1/payments", json={"out": True, "bolt11": sale["pr"]}
                )
            ).raise_for_status()
        for attempt in range(25):
            status = await call("GET", "/receipt/" + sale["id"])
            if status["status"] == "paid":
                break
            await asyncio.sleep(0.1)
        assert status["status"] == "paid", status
        assert status == await call("GET", "/receipt/" + sale["id"])
        print("Verified settlement and stable receipt", EXT, flush=True)
        assert status["ticket"] == sale["id"] and "email" not in status
        assert (await call("GET", path))["remaining"] == 5
        from lnbits.settings import Settings
        from unittest.mock import AsyncMock

        mailer = AsyncMock()
        with (
            patch.object(
                Settings, "is_email_notifications_configured", return_value=True
            ),
            patch("lnbits.core.services.notifications.send_email", mailer),
        ):
            sent = await call(
                "POST", "/manage", dict(action="notify", ticket=sale["id"])
            )
            assert sent["emailStatus"] == "accepted", sent.get("emailStatus")
            assert mailer.await_count == 1 and sale["id"] in str(mailer.call_args)
        check = dict(action="checkin", ticket=sale["id"])
        assert (await call("POST", "/manage", check))["status"] == "admitted"
        assert (await api.post(url + "/manage", json=check)).status_code == 400
        # Race for the last discounted seat. Only a paid receipt can be scanned.
        import nostr_sdk as nip
        from lnbits.settings import settings

        sender = nip.Keys.generate()
        recipient = nip.Keys.generate()
        last = dict(
            guest,
            wave=entry["waves"][1]["id"],
            promo="free",
            npub=recipient.public_key().to_bech32(),
        )
        attempts = await asyncio.gather(
            *(api.post(url + submit, json=last) for _ in range(2))
        )
        assert sorted(r.status_code for r in attempts) == [200, 400]
        free = next(r.json() for r in attempts if r.status_code == 200)
        assert free["amount"] == 0
        # No relay traffic. Verify the signed DM uses the configured protocol
        # and that only the disposable recipient can read the ticket link.
        relay = "wss://relay.invalid"
        publish = AsyncMock(return_value=("fixture", {relay: "accepted"}))
        with (
            patch.object(settings, "lnbits_nostr_notifications_enabled", True),
            patch.object(settings, "lnbits_nostr_notifications_protocol", "nip04"),
            patch.object(
                settings,
                "lnbits_nostr_notifications_private_key",
                sender.secret_key().to_hex(),
            ),
            patch.object(settings, "lnbits_nostr_messaging_relays", [relay]),
            patch("lnbits.core.wasm_ext.api.messaging.publish_event", publish),
        ):
            sent = await call(
                "POST", "/manage", dict(action="notify", ticket=free["id"])
            )
            assert sent["nostrStatus"] == "accepted" and publish.await_count == 1
            event = json.loads(publish.await_args.args[2])
            assert event["kind"] == 4 and free["id"] not in event["content"]
            plaintext = await nip.NostrSigner.keys(recipient).nip04_decrypt(
                sender.public_key(), event["content"]
            )
            assert "/ext/ticketdesk/r/" + free["id"] in plaintext
        print("Verified encrypted ticket delivery to a simulated relay", flush=True)
        scan = "/scan/" + entry["id"]
        await rejected(scan, dict(ticket=free["id"], code="wrong"))
        valid = dict(ticket=free["id"], code=entry["scanner"])
        assert (await call("POST", scan, valid))["status"] == "admitted"
        await rejected(scan, valid)
        request = dict(guest, promo="half", attempt=secrets.token_hex(16))
        discounted = await call("POST", submit, request)
        assert discounted == await call("POST", submit, request)
        await rejected(submit, dict(request, name="changed"))
        assert discounted["amount"] == 5
        await rejected("/manage", dict(action="checkin", ticket=discounted["id"]))
        from lnbits.core.crud.payments import get_standalone_payment, update_payment
        from lnbits.core.models.payments import PaymentState

        assert (await call("POST", "/manage", dict(action="recover")))["checked"] == 1
        assert (await call("GET", path))["remaining"] == 3
        held = next(
            o
            for o in (await call("GET", "/dashboard"))["orders"]
            if o["id"] == discounted["id"]
        )
        failed = await get_standalone_payment(held["hash"], incoming=True)
        assert failed and failed.pending
        failed.status = PaymentState.FAILED
        await update_payment(failed)
        assert (await call("GET", "/receipt/" + discounted["id"]))[
            "status"
        ] == "expired"
        assert (await call("GET", path))["remaining"] == 4
        assert (await call("GET", "/receipt/" + discounted["id"]))[
            "status"
        ] == "expired"
        print(
            "Verified wave limits, promos, scanner code, receipt privacy, messaging and expiry",
            flush=True,
        )
        print("Verified owner and public routes", EXT, flush=True)
        browser = await asyncio.create_subprocess_exec(
            "node",
            "dev/browser.mjs",
            cwd=ROOT,
            env=dict(
                os.environ,
                BASE_URL=base,
                ADMIN_TOKEN=token,
                ENTRY_ID=entry["id"],
                SCANNER_CODE=entry["scanner"],
            ),
        )
        if await browser.wait():
            raise RuntimeError("Browser verification failed")
        second = await call("POST", submit, dict(guest, refund="second@example.org"))
        async with httpx.AsyncClient(
            base_url=base, headers={"X-Api-Key": payer["adminkey"]}, trust_env=False
        ) as buyer:
            (
                await buyer.post(
                    "/api/v1/payments", json={"out": True, "bolt11": second["pr"]}
                )
            ).raise_for_status()
        assert (await call("GET", "/receipt/" + second["id"]))["status"] == "paid"
        # A mocked LNURL provider supplies an invoice from a second FakeWallet.
        current = (await call("GET", "/dashboard"))["entries"][0]
        await call(
            "POST",
            "/manage",
            dict(action="cancel", id=current["id"], revision=current["revision"]),
        )
        await rejected(submit, guest)
        assert (await call("GET", "/receipt/" + sale["id"]))["status"] == "canceled"
        mock_pr = (
            (
                await api.post(
                    "/api/v1/payments",
                    headers={"X-Api-Key": payer["adminkey"]},
                    json={"out": False, "amount": 10, "memo": "refund"},
                )
            )
            .raise_for_status()
            .json()["bolt11"]
        )
        fetch = AsyncMock(
            return_value=(
                SimpleNamespace(),
                SimpleNamespace(pr=mock_pr, successAction=None),
            )
        )
        refund = dict(action="refund", ticket=sale["id"])
        with patch("lnbits.core.services.lnurl.fetch_lnurl_pay_request", fetch):
            result = await call("POST", "/manage", refund)
            assert result["refundStatus"] == "refunded"
            await rejected("/manage", refund)
            assert fetch.await_count == 1
        reconciled = await call(
            "POST", "/manage", dict(action="reconcile", ticket=sale["id"])
        )
        assert reconciled["refundStatus"] == "refunded"
        print(
            "Verified cancellation, mock LNURL refund and duplicate prevention",
            flush=True,
        )
        # Simulate a delayed wallet response after an actual internal payment.
        from lnbits.core.services.payments import pay_invoice

        async def pending_result(**kwargs):
            result = await pay_invoice(**kwargs)
            assert result.success
            return result.model_copy(update={"status": PaymentState.PENDING})

        pending_pr = (
            (
                await api.post(
                    "/api/v1/payments",
                    headers={"X-Api-Key": payer["adminkey"]},
                    json={"out": False, "amount": 10, "memo": "pending refund"},
                )
            )
            .raise_for_status()
            .json()["bolt11"]
        )
        resolve = AsyncMock(
            return_value=(
                SimpleNamespace(),
                SimpleNamespace(pr=pending_pr, successAction=None),
            )
        )
        with (
            patch("lnbits.core.services.lnurl.fetch_lnurl_pay_request", resolve),
            patch("lnbits.core.services.payments.pay_invoice", pending_result),
        ):
            request = dict(action="refund", ticket=second["id"])
            await rejected("/manage", request)
            await rejected("/manage", request)
            assert resolve.await_count == 1
        pending = await call("GET", "/receipt/" + second["id"])
        assert pending["refundStatus"] == "pending"
        final = await call(
            "POST", "/manage", dict(action="reconcile", ticket=second["id"])
        )
        assert final["refundStatus"] == "refunded"
        await rejected("/manage", request)
        print(
            "Verified pending refund reconciliation without a second spend", flush=True
        )
        # Use the normal core fiat invoice path with a fake HTTPS provider.
        from lnbits.settings import FiatProviderLimits

        provider = SimpleNamespace(
            create_invoice=AsyncMock(
                return_value=SimpleNamespace(
                    failed=False,
                    checking_id="fixture-fiat",
                    payment_request="https://fixtures.invalid/pay",
                )
            )
        )
        with (
            patch.object(
                Settings, "get_fiat_providers_for_user", return_value=["stripe"]
            ),
            patch.object(Settings, "is_fiat_provider_enabled", return_value=True),
            patch.object(
                Settings, "get_fiat_provider_limits", return_value=FiatProviderLimits()
            ),
            patch(
                "lnbits.core.services.payments.get_fiat_provider",
                AsyncMock(return_value=provider),
            ),
        ):
            fiat_event = await call(
                "POST",
                "/manage",
                dict(
                    data,
                    title="Fiat test",
                    fiat="stripe",
                    waves=[dict(data["waves"][1], allowFiat=True)],
                ),
            )
            fiat = await call(
                "POST",
                "/submit/" + fiat_event["id"],
                dict(guest, wave=fiat_event["waves"][0]["id"], method="fiat"),
            )
            assert (
                fiat["pr"] == "https://fixtures.invalid/pay"
                and provider.create_invoice.await_count == 1
            )
            assert provider.create_invoice.call_args.kwargs["amount"] == 0.1
            assert (await call("GET", "/receipt/" + fiat["id"]))["status"] == "pending"
            payment = await get_standalone_payment(
                provider.create_invoice.call_args.kwargs["payment_hash"], incoming=True
            )
            assert payment and payment.pending and payment.amount == 100000
            payment.status = PaymentState.SUCCESS
            await update_payment(payment)
            assert (await call("GET", "/receipt/" + fiat["id"]))["ticket"] == fiat["id"]
        print(
            "Verified fiat checkout and settlement with simulated provider", flush=True
        )

        # Simulate a scanner and wallet inventory. Keep core owner, checkout
        # and status-token authorization, including snapshot and amount checks.
        from lnbits.core.wasm_ext.api import onchain
        from lnbits.core.crud.wallets import get_wallets, get_wallet

        owned = await get_wallet(wallet["id"])
        clock = int(time.time())
        chain = SimpleNamespace(
            id="chain-test",
            user=owned.user,
            name="On-chain simulator",
            currency=None,
            deleted=False,
            is_onchain_wallet=True,
            wallet_type="onchain",
            onchain_network="regtest",
            onchain_wallet_kind="watch-only",
            adminkey="fixture",
            onchain_meta=SimpleNamespace(
                masterpub="fixture", sync_error=None, sync_checked_at=clock
            ),
        )
        address = SimpleNamespace(
            id="fixture-address",
            address="mock-regtest-address",
            walet_id=chain.id,
            branch_index=0,
            has_activity=False,
        )
        snapshot = SimpleNamespace(
            address_id=address.id, checked_at=clock, transactions=[]
        )

        async def wallets(*args, **kwargs):
            return [*(await get_wallets(*args, **kwargs)), chain]

        allocate = AsyncMock(return_value=address)
        with (
            patch("lnbits.core.crud.wallets.get_wallets", wallets),
            patch.object(onchain, "require_onchain_payments", AsyncMock()),
            patch.object(onchain, "get_onchain_wallet", AsyncMock(return_value=chain)),
            patch.object(onchain, "get_fresh_address", allocate),
            patch.object(onchain, "get_address_by_id", AsyncMock(return_value=address)),
            patch.object(
                onchain, "get_onchain_sync_status", AsyncMock(return_value={})
            ),
            patch.object(
                onchain, "get_address_snapshot", AsyncMock(return_value=snapshot)
            ),
            patch.object(onchain, "address_script", return_value=b"fixture"),
        ):
            event = await call(
                "POST", "/manage", dict(data, title="Chain test", chain=chain.id)
            )
            checkout = dict(
                guest,
                wave=event["waves"][0]["id"],
                method="onchain",
                attempt=secrets.token_hex(16),
            )
            item = await call("POST", "/submit/" + event["id"], checkout)
            assert item == await call("POST", "/submit/" + event["id"], checkout)
            assert item["pr"] == "bitcoin:mock-regtest-address?amount=0.00000010"
            path = "/receipt/" + item["id"]
            receipt = await call("GET", path)
            assert receipt["status"] == "pending" and "statusToken" not in receipt
            snapshot.transactions.append(
                dict(
                    txid="1" * 64,
                    status=dict(confirmed=False),
                    vout=[dict(value=10, scriptpubkey_address=address.address)],
                )
            )
            waiting = await call("GET", path)
            assert (
                waiting["status"] == "pending"
                and waiting["received"] == 10
                and "pr" not in waiting
            )
            assert not (await call("POST", "/submit/" + event["id"], checkout))["pr"]
            snapshot.transactions[0]["status"] = dict(confirmed=True, block_height=1)
            assert (await call("GET", path))["ticket"] == item["id"]
            assert allocate.await_count == 1

            # Backdate only the component's clock for issuance. Keep the
            # scanner's normal checks for fresh snapshots and matching tokens.
            address.id = "second-address"
            address.address = "mock-second-address"
            snapshot.address_id = address.id
            snapshot.transactions.clear()
            before = (await call("GET", "/view/" + event["id"]))["remaining"]
            with patch(
                "lnbits.core.wasm_ext.api.host.time",
                SimpleNamespace(time=lambda: clock - 86401),
            ):
                older = await call(
                    "POST",
                    "/submit/" + event["id"],
                    dict(checkout, attempt=secrets.token_hex(16)),
                )
            late = "/receipt/" + older["id"]
            assert (await call("GET", "/view/" + event["id"]))[
                "remaining"
            ] == before - 1
            assert (await call("GET", late))["status"] == "expired"
            assert (await call("GET", late))["status"] == "expired"
            assert (await call("GET", "/view/" + event["id"]))["remaining"] == before
            snapshot.transactions.append(
                dict(
                    txid="2" * 64,
                    status=dict(confirmed=True, block_height=2),
                    vout=[dict(value=10, scriptpubkey_address=address.address)],
                )
            )
            status = await call(
                "POST", "/manage", dict(action="refresh", ticket=older["id"])
            )
            assert status["status"] == "late payment"
            assert "ticket" not in await call("GET", late)
            await rejected("/manage", dict(action="checkin", ticket=older["id"]))
            assert (await call("GET", "/view/" + event["id"]))["remaining"] == before
        print(
            "Verified on-chain reservation and confirmed scan with simulated wallet",
            flush=True,
        )

        from lnbits.core.crud.scheduler import get_scheduled_jobs_paginated
        from lnbits.core.wasm_ext.wasm.scheduler import dispatch_wasm_schedule

        jobs = await get_scheduled_jobs_paginated("extension:" + EXT, owned.user)
        assert len(jobs.data) == 1
        job = jobs.data[0]
        (
            await api.post(
                endpoint + "/permissions/background-payment",
                json={
                    "wallet_id": wallet["id"],
                    "max_amount": 10,
                    "destination_policy": "external_allowed",
                },
            )
        ).raise_for_status()

        async def paid_ticket():
            e = await call(
                "POST",
                "/manage",
                dict(
                    data, title="Capped refunds", email=False, nostr=False, autoLimit=10
                ),
            )
            booking = await call(
                "POST",
                "/submit/" + e["id"],
                dict(guest, wave=e["waves"][0]["id"], refund="test@example.org"),
            )
            async with httpx.AsyncClient(
                base_url=base,
                headers={"X-Api-Key": payer["adminkey"]},
                trust_env=False,
                timeout=30,
            ) as buyer:
                (
                    await buyer.post(
                        "/api/v1/payments", json={"out": True, "bolt11": booking["pr"]}
                    )
                ).raise_for_status()
            assert (await call("GET", "/receipt/" + booking["id"]))["status"] == "paid"
            return e, booking["id"]

        # Require the owner grant, both stored caps, an unused Lightning
        # ticket, a canceled event and an invoice for the exact paid amount.
        with patch(
            "lnbits.core.services.lnurl.fetch_lnurl_pay_request", AsyncMock()
        ) as fetch:
            for amount in (10, 9):
                e, order = await paid_ticket()
                invoice = (
                    (
                        await api.post(
                            "/api/v1/payments",
                            headers={"X-Api-Key": payer["adminkey"]},
                            json={
                                "out": False,
                                "amount": amount,
                                "memo": "test refund",
                            },
                        )
                    )
                    .raise_for_status()
                    .json()["bolt11"]
                )
                fetch.return_value = (
                    SimpleNamespace(),
                    SimpleNamespace(pr=invoice, successAction=None),
                )
                fetch.reset_mock()
                await dispatch_wasm_schedule(job)
                assert fetch.await_count == 0
                await call(
                    "POST",
                    "/manage",
                    dict(action="cancel", id=e["id"], revision=e["revision"]),
                )
                await dispatch_wasm_schedule(job)
                await dispatch_wasm_schedule(job)
                updated = next(
                    o
                    for o in (await call("GET", "/dashboard"))["orders"]
                    if o["id"] == order
                )
                assert fetch.await_count == 1, updated
                if amount == 10:
                    assert updated["refundStatus"] == "refunded", updated
                    await rejected("/manage", dict(action="refund", ticket=order))
                else:
                    assert "refundStatus" not in updated
                    assert updated["automaticState"] == "Invalid refund invoice"
            e, order = await paid_ticket()
            e = await call(
                "POST",
                "/manage",
                dict(action="stopRefunds", id=e["id"], revision=e["revision"]),
            )
            await call(
                "POST",
                "/manage",
                dict(action="cancel", id=e["id"], revision=e["revision"]),
            )
            await dispatch_wasm_schedule(job)
            assert fetch.await_count == 1
        print(
            "Verified automatic opt-in refunds, amount mismatch, deactivation and no repeated attempts",
            flush=True,
        )


async def test_server(data):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        os.environ.update(
            HOST="127.0.0.1",
            PORT=str(port),
            LNBITS_BASEURL=base,
            LNBITS_BACKEND_WALLET_CLASS="FakeWallet",
            LNBITS_ADMIN_UI="true",
            LNBITS_ALLOW_NEW_ACCOUNTS="true",
            LNBITS_DATA_FOLDER=data,
            LNBITS_DATABASE_URL="",
            LNBITS_EXTENSIONS_PATH=data,
            LNBITS_WASM_EXTENSIONS_PATH=f"{data}/wasm_extensions",
            LNBITS_EXTENSIONS_MANIFESTS=json.dumps(
                [ORIGINAL_MANIFEST] if ORIGINAL else []
            ),
            LNBITS_EXTENSIONS_DEFAULT_INSTALL="[]",
            LNBITS_WASM_EXTENSIONS_MANIFESTS=json.dumps([SOURCE]),
            AUTH_HTTPS_ONLY="false",
            DEBUG="false",
            LNBITS_ENABLE_LOG_TO_FILE="false",
        )
        os.chdir(CORE)
        sys.path.insert(0, str(CORE))
        from lnbits.app import create_app
        from lnbits.settings import settings

        assert Path(settings.lnbits_path).resolve() == CORE / "lnbits"
        assert settings.lnbits_backend_wallet_class == "FakeWallet"
        if not PUBLISHED:
            local_artifacts()
        from lnbits.core import tasks
        from lnbits.utils import exchange_rates

        async def test_price(currency):
            return 100000.0

        async def test_rates(currency):
            return [("fixture", 100000.0)]

        tasks.btc_price_from_aggregator = exchange_rates.btc_price_from_aggregator = (
            test_price
        )
        tasks.btc_rates = exchange_rates.btc_rates = test_rates
        server = uvicorn.Server(uvicorn.Config(create_app(), log_level="warning"))
        serving = asyncio.create_task(server.serve(sockets=[sock]))
        try:
            async with asyncio.timeout(90):
                while not server.started:
                    if serving.done():
                        raise RuntimeError("Core failed to start")
                    await asyncio.sleep(0.05)
            await run_tests(base)
        finally:
            server.should_exit = True
            await asyncio.wait_for(serving, 15)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as data:
        asyncio.run(test_server(data))
