# Nostr Tipbot

A Rust WebAssembly extension for LNbits. Its extension ID is `nostrtipbot`. Each installation has its own bot keys, database, and schedules.

Tip and receive Lightning payments in a Nostr conversation. `/price` uses USD. `/price EUR` uses euros. Currency codes are case-insensitive and come from the LNbits instance’s exchange-rate settings.

## Set up a bot

1. Install the admin-only WASM extension on an LNbits build with the Nostr host utilities, outbound WebSockets and the `wallet.create_wallet` and `wallet.get_lightning_address` host methods. The administrator approves the extension permissions and grants access to each operator.
2. Open **Nostr Tipbot** to generate your bot identity. LNbits stores its private key in your owner-scoped extension database. The UI shows the public `npub`. Under **Bot identity**, its owner can select **Copy bot nsec** to back up the private key. Back up the LNbits database to preserve bot identities and private-group tickets.
3. Expand **Relays** to see connection status and add or remove relay URLs. **Next retry** shows the local time at which a relay can be tried again. Failed attempts wait 1, 2, 3 minutes and so on, up to 10 minutes. **Reset** sets the wait back to one minute. The recovery job tries again on its first scheduled check after that time. New bots have `wss://relay.nostr.com` configured. Each bot supports up to 16 relays. To connect all 16, set **Outbound WebSockets per user** to 16 in Nostr Tipbot’s LNbits WASM runtime limits and approve 16 jobs for its `maintain` handler. Include one shared with each group you want the bot to hear. Configure public room addresses under **Settings**, then select **Start bot**. Removing the last relay stops the bot.
4. Send a command by DM, invite the bot’s public key to an Anagram private group, or post in a configured public room. Send `/help` for the available commands. If several bots are present, use `nostr:<bot npub> /price EUR` to address one. Anagram profile mentions (`nostr:nprofile…`) work too.

Expand **Private groups** to see each group by name. **Unsubscribe** stops the bot from reading and replying in that group. **Subscribe** resumes it.

Each approved LNbits user has one bot. Its key, relay list, and group tickets survive stopping the bot and restarting LNbits. Back up both the core and Nostr Tipbot databases together so the wallet links survive a restore.

## Bot settings and users

Open **Settings** to edit the bot’s name, description, picture URL and public rooms. Save a profile change to publish its signed Nostr metadata to each configured relay. When chat is stopped, the profiles job handles outstanding profile requests. Once those requests finish, opening the extension disables the idle job. A relay acknowledgment clears its pending publication.

Paste a replacement nsec in **Settings** to switch identities. Leaving the field blank keeps the current key. The new npub keeps the same wallets, command history and block list. Private groups must invite the new npub. The bot drops queued chat messages and private-group tickets tied to the previous identity.

The **Users** table includes senders and tip recipients with a wallet, plus people added manually using **Block an npub**. Unblocking a manually added person keeps their directory entry and does not create a wallet. Price and help requests do not register users. Nostr Tipbot looks up signed profiles on its configured relays and shows the npub when a name is unavailable. Use the search field for part of a name or npub, and **Blocked only** to show blocked users.

## Commands

| Command | Result |
| --- | --- |
| `/help` | Show the available commands. |
| `/price EUR` | Quote one bitcoin in euros. Omit the currency for USD. |
| `/invoice 1000 coffee` | Create a 1,000-sat invoice with an optional note (up to 512 characters). The bot sends the requester a private DM when LNbits confirms payment. |
| `/invoice EUR 5 coffee` | Create an invoice for the whole-sat equivalent of €5 at the current LNbits rate. |
| `/pay <bolt11> [memo]` | Pay a fixed-amount Lightning invoice. Uses the same payment and receipt handling as `/tip <bolt11>`. |
| `/tips` (in a reply) | Show the number and total sats of confirmed reply tips for that message in this chat. Tracking starts with version 0.4.0. |
| `/history [count]` | Privately list your latest completed tips sent and received, newest first. Defaults to 10. Accepts 1–100. |
| `/tip 100 coffee` (in a reply) | Tip the author of the message you replied to. The memo is optional. |
| `/lnaddress` | Receive your wallet’s Lightning address in a one-to-one DM. The LNbits instance must have core Lightning addresses enabled and a public `LNBITS_BASEURL`. |
| `/balance [EUR]` | Privately show your balance in sats. Add a currency code for its approximate value at the current rate. |
| `/tip <npub or Lightning address> EUR 5.50 coffee` | Convert €5.50 to whole sats at the LNbits rate and tip that amount. |
| `/tip nostr:<npub> 100 thanks` | Send 100 sats to that Nostr user, creating their wallet on their first tip. An Anagram nprofile mention also works. |
| `/tip alice@example.org 100 thanks` | Pay a Lightning address. The provider receives the memo if it supports comments. |
| `/tip <bolt11> thanks` | Pay the amount on a fixed, whole-sat invoice and record the memo on the outgoing payment. |

In a public room, private group or multi-person DM, prefix `/tip` or `/pay` with `nostr:<bot npub>` to select which bot should spend. In a one-to-one DM, a bare `/tip` is enough. Select a recipient by replying to a message, or by their Nostr key or Lightning address. For a reply, the bot looks up the original message among the last 512 verified messages it saw. It checks that both messages belong to the same conversation. If the original is unavailable, specify the npub. A display name alone cannot identify a payee.

History includes confirmed tips paid to Lightning addresses and invoices. When the bot can identify the receiving wallet, it also shows the tip to that recipient. Ordinary deposits and failed or pending tips are excluded. On upgrade, the bot imports existing confirmed tips in batches. Version 0.1 did not store their timestamps, so those appear in a separate section with unknown order.

Put the currency before the amount. For example, `EUR 5.50` means euros, while `500 coffee` means 500 sats with a memo. Nostr Tipbot uses the currencies enabled in LNbits, rounds down to whole sats, and saves the conversion before paying. A BOLT11 invoice sets its own amount.

After a confirmed tip to an npub, the payment job sends a private receipt with the sender’s profile name (or npub), the sats received, and the original fiat amount if specified. Nostr Tipbot publishes the same encrypted receipt to the bot’s configured relays. The recipient’s client needs to read at least one of those relays.

The operator owns the LNbits wallets. Each bot links a full Nostr pubkey to a separate wallet. The visible wallet name keeps `npub1`, five characters of the key and its last five characters. The host grants spending on each newly created wallet up to the instance limit. The operator can reduce or revoke that wallet’s background spending grant. Under **Users**, enter an npub or use the Block button on its row to block commands and incoming tips for that identity. An external Lightning address or invoice does not identify a Nostr user. Nostr Tipbot also checks its own invoices against the block list.

Run one LNbits worker for the bot. LNbits serializes the bot’s event, settings and scheduled handlers per owner within that process. Nostr Tipbot persists each verified command ID and records the outgoing payment hash before calling LNbits. On restart it checks that payment in the sender’s wallet. If wallet creation is interrupted between LNbits creating it and Nostr Tipbot saving its ID, Nostr Tipbot leaves the binding pending for operator reconciliation and never selects a wallet by its shortened name.

## Delivery

- **DMs.** Nostr Tipbot advertises its own inbox with a signed kind 10050 event and uses NIP-17 gift wrapping. For compatibility with clients that have no published inbox, Nostr Tipbot sends replies back to each configured relay that actually delivered the command. This differs from the NIP-17 inbox-only publishing rule. In a multi-person DM, each recipient gets a separate encrypted wrap.
- **NIP-171 private groups.** The bot accepts an encrypted ticket signed by the group, listens for messages addressed to the current epoch key, verifies the sender’s ticket proof and attaches its own proof to its reply. Conflicting tickets pause replies for that epoch. A valid higher epoch restores them. Nostr Tipbot normally shares one WebSocket per configured relay for DMs, public rooms and subscribed groups. When a relay requests NIP-42 authentication, Nostr Tipbot signs its challenge with the bot key and each active group epoch key. If the relay accepts the bot and then rejects a group as already authenticated, Nostr Tipbot uses one extra connection on that relay for the group. It signs that connection’s own challenge with the group key. Only one such group can use the extra connection at a time, and both sockets count toward the host limit. A rate-limit reply pauses the entire relay. Group subscriptions stay live and replies go back to the relays that delivered the command.
- **Anagram public rooms.** The bot reads signed kind 9 messages for the configured room addresses and replies on the originating relay with the same room address and a reference to the original post.
- **Timing and limits.** The bot processes incoming commands as they arrive. Each configured relay gets its own recovery job every minute. Adding or removing a relay updates its job. With more than three relays, private group subscription changes reach the other relays on their next recovery check. Two shared jobs retry one message and check one payment or notification each minute. A separate job refreshes profiles and clears expired receipts every five minutes. Each job has its own WASM fuel budget. An interrupted envelope gets one retry; a second failure leaves a short-lived failure receipt and other commands continue. The bot caches each finished reply for 15 minutes, keyed by the original command ID (the inner message ID for DMs). A copy arriving on a second relay gets the same signed reply. An acknowledgment stops retries on that relay only. The bot reuses its named connections to the configured relays.

## Build and test

Install stable Rust with the `wasm32-wasip2` target, Python 3, and Node.js 24. Run `make check` for Rust and browser-script checks, then `make package` to compile the release component and create `dist/nostrtipbot.zip`.

Run `make check-host PYTHON=/path/to/lnbits/.venv/bin/python` with the Nostr-enabled LNbits checkout on `PYTHONPATH`. This runs the actual component with Wasmtime, LNbits host services, temporary SQLite storage, and simulated relays. Run `make check-relay` for the packaged bot, LNbits and a Nostr relay in a temporary Docker Compose project.
