# Ticket Desk

Rust WASM migration of [LNbits Events](https://github.com/lnbits/events/tree/992a3ee943ad4c5802bb7086c9b8944b449a6e0b) by talvasconcelos, dni, prusnak, Ben Arc, motorina0 and contributors. For review on an isolated FakeWallet installation. Do not enter real payment or attendee data.

## Running an event

1. Choose **New event**, a Lightning wallet and an optional receiving-ready on-chain wallet or enabled fiat provider. Use the registration page QR to share the event.
2. Set sales windows, capacity and prices for up to twelve ticket waves. Browser times use the local time zone. Sales windows exclude the closing instant. An optional minimum sales requirement cancels the event when the final wave closes below that threshold. Promo codes can discount up to 100%. Public images uploaded through the LNbits Assets bridge remain public until removed from Assets.
3. Guests choose a wave and enter contact information. The registration page reserves a seat transactionally before creating a checkout. Repeating the same request with the same random attempt ID returns the existing booking. The same browser tab can recover a lost response by reloading the registration page. Save the private receipt URL before leaving the page. A paid receipt includes a ticket QR.
4. Admit attendees in the dashboard or share the scanner URL and separate private scanner code with staff. Replace the code to revoke access. Enter a ticket ID or approve the host camera prompt. The scanner can admit a ticket only once and only for its event. It returns the guest name and wave, excluding private contact and payment details.
5. The tickets panel supports search and CSV export on each page. Events with reservations must be canceled instead of deleted, preserving payment records.

## Payment and delivery rules

- The component verifies the core invoice binding, wallet, amount and settlement state. A user schedule checks a rotating batch of pending reservations each minute. Lightning invoices request a 15-minute expiry. A definitive failed invoice releases a seat once. An unexpected late payment requires a refund review. No seat is released solely because a countdown elapsed.
- On-chain checkout uses core address reservations and token-bound scan totals. Confirmation is required by default. Accepting unconfirmed deposits is optional and carries double-spend risk. A fresh empty scan after 24 hours releases an unpaid seat once. A previously observed, incomplete or uncertain on-chain payment keeps its seat for review. After activity appears, the checkout hides its payment QR to prevent repeat payments. For an expired address use **Refresh payment** or reopen the private receipt to check for late deposits. A late payment requires refund review and cannot issue a ticket. Reconcile interrupted issuance or inconsistent scanner state with the wallet before taking further action.
- By default the organizer confirms individual refunds to the recorded Lightning address or LNURL. The refund is the received amount, rounded down to whole sats, paid from the event Lightning wallet. Review the destination, amount and any fiat chargeback or on-chain risk. The extension records one exact invoice and a spend claim before sending. Pending or failed refunds are never paid again automatically. **Check refund** refreshes a matching checking ID. A lost result without an outgoing reference requires manual ledger review.
- For automatic refunds the organizer must set a nonzero **Maximum refund per ticket** and approve a separate background wallet grant. This grant allows external payments across events on that wallet, up to the approved amount per payment. Routing fees may apply. The schedule can refund at most one unused Lightning ticket per run after cancellation or missed minimum sales. The ticket must have an address and meet both its original and current limits. Fiat, on-chain, admitted and late payments require individual review. Use **Stop automatic refunds** to disable future attempts. Separately revoke the wallet grant in LNbits when no longer needed. Check unresolved attempts with the wallet. A failed or interrupted attempt is never repeated automatically.
- Email and Nostr messages use the server's configured channels, credentials and limits. Ticket Desk accepts an npub for Nostr delivery. A wallet-bound paid event can send once per enabled channel. For free or on-chain tickets and payments recovered by polling, the organizer can choose **Resend ticket**. The host can send to explicit recipients from a logged-in user action or wallet payment event. Public checkout and schedules cannot send directly. Review channel status before resending, as delivery may be uncertain.
- Receipt links and scanner codes are bearer credentials. Keep them private. Reopening a receipt recovers its saved checkout. An interrupted issuing record needs manual reconciliation. This migration does not import historical Python data.

## Verification

Use Rust 1.96.1, Node.js 24 and Python 3.12. Set `LNBITS_CORE_PATH` to an isolated checkout of [LNbits dev](https://github.com/lnbits/lnbits/commit/1e19454393f2f3b8479ec2decd1e1ff636c20ea8).

```sh
rustup target add wasm32-wasip2
(cd "$LNBITS_CORE_PATH" && uv sync --locked && npm ci --ignore-scripts && npx playwright install chromium)
make check
make test-integration PYTHON="$LNBITS_CORE_PATH/.venv/bin/python"
(cd dist && shasum -a 256 -c SHA256SUMS)
```

The verify job runs formatting, native and WASM Clippy, Rust tests, the release build and installation on a temporary SQLite and FakeWallet host. The fixture checks manifest permissions, component exports and reactivation. Tests cover Lightning settlement, concurrent seat claims, promo codes, expiry, cancellation and refunds. Fiat checkout, on-chain scans, email, Nostr relay responses and LNURL providers use fixtures. A disposable Nostr recipient decrypts the test ticket. The user schedule checks capped refunds, mismatched amounts and deactivation. Desktop and mobile Chromium exercise management, checkout, ticket display and manual staff check-in. Real providers, physical camera access, production relays and chain reorganizations are outside these tests.

The [MIT license](LICENSE) is preserved. The host harness and bridge adapt code from LNbits offlinepos and twentyone under the other included licenses.
