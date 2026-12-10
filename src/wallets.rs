use crate::{
    bot::{Bot, Outgoing},
    commands::{Amount, Command, MAX_SATS, Target},
    events::Event,
    lnbits::extension::{host, utils_currencies as currencies, utils_lightning as lightning},
    money,
    store::*,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const INTERRUPTED: &str =
    "This command was interrupted before payment. Send a new command to try again.";
const UNAVAILABLE: &str =
    "Wallet creation was interrupted. Ask the bot operator to check the wallet.";
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    event: String,
    sender: String,
    origins: BTreeSet<String>,
    amount: u64,
    name: String,
    recipient: Option<String>,
    fiat: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_message: Option<String>,
    wallet_id: String,
    hash: String,
    reply: String,
    notice: Option<String>,
    checks: u32,
    missed_checks: u32,
    acked: BTreeSet<String>,
    gift: Option<Value>,
    amount_text: String,
}
impl Entry {
    fn write(&self, status: &str, next: u64) {
        let mut row =
            json!({"id":self.id,"status":status,"next_check":next,"value_json":stringify(self)});
        // New tips enter history on confirmation. Preserve the import flag on later writes.
        if self.name != "tip" || status == "processing" {
            row["history_checked"] = json!(true);
        }
        put("commands", row);
    }
    fn done(&mut self, reply: &str) -> String {
        self.reply = reply.into();
        self.write("done", 0);
        self.reply.clone()
    }
    fn confirm(&mut self, bot: &Bot, notify: bool) -> String {
        let text = self.amount_text();
        self.record_history(bot, &text, false);
        if let Some(recipient) = &self.recipient {
            let id = format!("{}:tip-receipt:{}", bot.id, self.hash);
            if get("commands", &id).is_none() {
                Entry {
                    id,
                    sender: self.sender.clone(),
                    recipient: Some(recipient.clone()),
                    amount_text: text.clone(),
                    ..Default::default()
                }
                .write("tip-receipt", 0);
            }
        }
        self.reply = format!("Sent {text}.");
        if notify {
            self.notice = Some(self.reply.clone());
        }
        self.write(if notify { "notify" } else { "done" }, 0);
        self.reply.clone()
    }
    fn amount_text(&self) -> String {
        money::amount_text(
            self.amount,
            self.fiat
                .as_ref()
                .map(|(currency, amount)| (currency.as_str(), amount.as_str())),
        )
    }

    fn record_history(&self, bot: &Bot, amount: &str, legacy: bool) {
        if get("tip_history", &self.id).is_some() {
            return;
        }
        let recipient = self.recipient.clone().or_else(|| {
            let invoice = record::<Value>("invoices", &format!("{}:{}", bot.id, self.hash))?;
            Some(invoice["recipient"].as_str()?.to_owned())
        });
        // Negative positions sort newest first and preserve confirmation order within a second.
        // Old command records have no timestamp; keep those after all newly confirmed tips.
        let position = if legacy {
            0
        } else {
            page("tip_history", json!({}), "position", 1, 0, "")
                .0
                .first()
                .and_then(|row| row["position"].as_i64())
                .unwrap_or(0)
                - 1
        };
        let sent_to = recipient.as_deref().map(short_npub).unwrap_or_else(|| {
            self.address
                .as_deref()
                .map(|s| s.chars().take(64).collect())
                .unwrap_or_else(|| "Lightning invoice".into())
        });
        let mut row = json!({
            "id":self.id, "sender":self.sender, "recipient":recipient.unwrap_or_default(),
            "sent_to":sent_to, "received_from":short_npub(&self.sender), "amount":amount, "position":position
        });
        if let Some(message) = &self.reply_message {
            let (total, _, _) = message_totals(message);
            row["reply_message"] = json!(message);
            row["reply_total_sats"] = json!((total + u128::from(self.amount)).to_string());
        }
        // Persist the running total in the same row as the unique confirmed tip.
        put("tip_history", row);
    }

    fn pending_text(&self) -> String {
        format!(
            "Checking your {} sat tip. I’ll DM you the result.",
            self.amount
        )
    }
}
fn short_npub(key: &str) -> String {
    let npub = encode("npub", key);
    format!("{}…{}", &npub[..12], &npub[npub.len() - 6..])
}

// Import old installations a few records per invocation to stay within the WASM fuel budget.
pub fn import_history(bot: &Bot) -> bool {
    let (rows, total) = page("commands", json!({"history_checked":false}), "id", 8, 0, "");
    for mut row in rows {
        let entry: Entry = decode(string(&row, "value_json"));
        if entry.name == "tip" && !entry.hash.is_empty() {
            let amount = entry.amount_text();
            if entry.reply == format!("Sent {amount}.") {
                entry.record_history(bot, &amount, true);
            }
        }
        row["history_checked"] = json!(true);
        put("commands", row);
    }
    total > 8
}

fn message_totals(message: &str) -> (u128, u64, Option<String>) {
    let (rows, count) = page(
        "tip_history",
        json!({"reply_message": message}),
        "position",
        1,
        0,
        "",
    );
    match rows.first() {
        Some(row) => (
            string(row, "reply_total_sats")
                .parse()
                .expect("Invalid stored reply tip total"),
            count,
            Some(string(row, "recipient").to_owned()),
        ),
        None => (0, 0, None),
    }
}

pub fn message_tips(message: &str, hint: Option<&str>) -> String {
    let (total, count, recipient) = message_totals(message);
    if hint
        .zip(recipient.as_deref())
        .is_some_and(|(key, author)| key != author)
    {
        return "The reply does not match the author of that message.".into();
    }
    let unit = if count == 1 { "tip" } else { "tips" };
    format!(
        "{count} {unit} · {} sats",
        money::grouped_digits(&total.to_string())
    )
}

pub fn history(bot: &Bot, key: &str, limit: u32) -> String {
    let importing = import_history(bot);
    let mut tips = page(
        "tip_history",
        json!({"sender":key}),
        "position",
        limit,
        0,
        "",
    )
    .0;
    tips.extend(
        page(
            "tip_history",
            json!({"recipient":key}),
            "position",
            limit,
            0,
            "",
        )
        .0,
    );
    tips.sort_by_key(|row| row["position"].as_i64().unwrap_or_default());
    let mut lines = Vec::new();
    let mut older = false;
    for row in tips.into_iter().take(limit as usize) {
        if row["position"] == 0 && !older {
            lines.push("Earlier tips (order unknown):".to_owned());
            older = true;
        }
        let amount = string(&row, "amount");
        lines.push(if row["sender"] == key {
            format!("Sent {amount} to {}.", string(&row, "sent_to"))
        } else {
            format!("Received {amount} from {}.", string(&row, "received_from"))
        });
    }
    if importing {
        lines.push("Earlier tips are still being imported.".into());
    }
    if lines.is_empty() {
        "No completed tips yet.".into()
    } else {
        lines.join("\n")
    }
}
pub fn lightning_address(bot: &Bot, key: &str) -> String {
    let Some(wallet_id) = wallet(bot, key) else {
        return UNAVAILABLE.into();
    };
    host::get_lightning_address(&host::WalletRequest { wallet_id })
        .lightning_address
        .unwrap_or_else(|| "Lightning addresses are unavailable on this LNbits instance.".into())
}

fn wallet(bot: &Bot, key: &str) -> Option<String> {
    let id = format!("{}:{key}", bot.id);
    if let Some(binding) = get("wallets", &id)
        && binding["manual_only"] != true
    {
        return binding["wallet_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    let npub = encode("npub", key);
    // Reserve the binding before creating a wallet. A trap cannot assign someone else's wallet.
    put(
        "wallets",
        json!({"id":id,"wallet_id":"","npub":npub,"manual_only":false}),
    );
    let name = format!("{}...{}", &npub[..10], &npub[npub.len() - 5..]);
    let created = host::create_wallet(&host::CreateWalletRequest { name: Some(name) });
    put(
        "wallets",
        json!({"id":id,"wallet_id":created.wallet_id,"npub":npub}),
    );
    Some(created.wallet_id)
}
fn invoice(
    bot: &Bot,
    e: &Entry,
    recipient: &str,
    wallet_id: &str,
    memo: &str,
    notify: bool,
) -> host::InvoiceResponse {
    let res = host::create_invoice(&host::InvoiceRequest {
        wallet_id: wallet_id.into(),
        amount: e.amount as f64,
        currency: "sat".into(),
        memo: memo.into(),
        tag: "nostrtipbot".into(),
        extra: vec![("source_id".into(), e.id.clone())],
    });
    save_record(
        "invoices",
        &format!("{}:{}", bot.id, res.payment_hash),
        &json!({"command":e.id,"recipient":recipient,"walletId":wallet_id,"notify":notify}),
    );
    res
}
pub fn remember(bot: &Bot, event: &str, url: &str) {
    if let Some(row) = get("commands", &format!("{}:{event}", bot.id)) {
        let mut e: Entry = decode(string(&row, "value_json"));
        if e.origins.insert(url.into()) {
            e.write(
                string(&row, "status"),
                row["next_check"].as_u64().unwrap_or(0),
            );
        }
    }
}
fn exchange_rate(currency: &str) -> Result<f64, String> {
    if !currencies::list_currencies()
        .currencies
        .iter()
        .any(|code| code == currency)
    {
        return Err(format!("Unsupported currency: {currency}."));
    }
    let rate = currencies::rate(&currencies::Code {
        currency: currency.into(),
    })
    .rate;
    if rate.is_finite() && rate > 0.0 {
        Ok(rate)
    } else {
        Err(format!("Exchange rate unavailable for {currency}."))
    }
}

pub fn execute(bot: &Bot, event: &Event, cmd: &Command, url: &str) -> String {
    let id = format!("{}:{}", bot.id, event.id);
    let clock = now();
    if let Some(row) = get("commands", &id) {
        let mut old: Entry = decode(string(&row, "value_json"));
        old.origins.insert(url.into());
        if row["status"] == "processing" {
            return old.done(INTERRUPTED);
        }
        old.write(
            string(&row, "status"),
            row["next_check"].as_u64().unwrap_or(0),
        );
        return old.reply;
    }
    let mut e = Entry {
        id,
        event: event.id.clone(),
        sender: event.pubkey.clone(),
        origins: BTreeSet::from([url.into()]),
        ..Default::default()
    };
    let amount = match cmd {
        Command::Balance(_) => {
            e.name = "balance".into();
            None
        }
        Command::Invoice(amount, _) => {
            e.name = "invoice".into();
            Some(amount)
        }
        Command::Tip { target, amount, .. } => {
            e.name = "tip".into();
            if let Target::Address(address) = target {
                e.address = Some(address.clone());
            }
            if let Target::Person { key, reply_message } = target {
                if bot.banned.contains(key) {
                    return "This recipient is blocked.".into();
                }
                if key == &event.pubkey {
                    return "Choose a different recipient.".into();
                }
                e.recipient = Some(key.clone());
                e.reply_message = reply_message.clone();
            }
            Some(amount)
        }
        _ => unreachable!("Only wallet commands are dispatched here"),
    };
    match amount {
        Some(Amount::Sats(n)) => e.amount = *n,
        Some(Amount::Fiat(cur, val)) => {
            let rate = match exchange_rate(cur) {
                Ok(rate) => rate,
                Err(message) => return e.done(&message),
            };
            let Some(n) = money::fiat_sats(val, rate) else {
                return e.done("Choose an amount between 1 sat and the supported maximum.");
            };
            e.amount = n;
            e.fiat = Some((cur.clone(), val.clone()));
        }
        Some(Amount::Encoded) | None => {}
    }
    e.write("processing", clock + 60);
    if let Command::Tip {
        target: Target::Invoice(bolt),
        ..
    } = cmd
    {
        let req = lightning::Invoice {
            bolt11: bolt.clone(),
        };
        if !lightning::validate_invoice(&req).valid {
            return e.done("Invalid Lightning invoice.");
        }
        let decoded = lightning::decode_invoice(&req);
        let Some(msat) = decoded
            .amount_msat
            .filter(|n| *n > 0 && n % 1000 == 0 && n / 1000 <= MAX_SATS)
        else {
            return e.done("Use an invoice for a positive whole number of sats.");
        };
        e.amount = msat / 1000;
    }
    let Some(sender_wallet) = wallet(bot, &e.sender) else {
        return e.done(UNAVAILABLE);
    };
    e.wallet_id = sender_wallet.clone();
    if let Command::Invoice(_, note) = cmd {
        let inv = invoice(
            bot,
            &e,
            &e.sender,
            &sender_wallet,
            if note.is_empty() {
                "Nostr Tipbot deposit"
            } else {
                note
            },
            true,
        );
        e.hash = inv.payment_hash;
        e.reply = inv.payment_request;
        e.write("awaiting", clock + 300);
        return e.reply;
    }
    let balance = host::wallet_balance(&host::WalletRequest {
        wallet_id: sender_wallet.clone(),
    })
    .balance_sat;
    if let Command::Balance(currency) = cmd {
        let reply = match currency {
            None => format!("Your balance: {balance} sats."),
            Some(cur) => match exchange_rate(cur) {
                Ok(rate) => format!(
                    "Your balance: {balance} sats (≈ {:.2} {cur}).",
                    balance as f64 / rate
                ),
                Err(message) => format!("Your balance: {balance} sats. {message}"),
            },
        };
        return e.done(&reply);
    }
    let Command::Tip { target, memo, .. } = cmd else {
        unreachable!()
    };
    if balance < e.amount as i64 {
        return e.done("Insufficient funds for this tip.");
    }
    let description = if memo.is_empty() {
        "Nostr Tipbot tip"
    } else {
        memo.as_str()
    };
    let payment_request = match target {
        Target::Person { key, .. } => {
            let Some(dest) = wallet(bot, key) else {
                return e.done(UNAVAILABLE);
            };
            let inv = invoice(bot, &e, key, &dest, description, false);
            e.hash = inv.payment_hash;
            inv.payment_request
        }
        target => {
            let bolt = match target {
                Target::Address(address) => {
                    let res = host::pay_lnurl(&host::LnurlRequest {
                        wallet_id: sender_wallet.clone(),
                        lnurl: address.clone(),
                        amount: e.amount as f64,
                        currency: "sat".into(),
                        comment: (!memo.is_empty()).then(|| memo.clone()),
                        description: memo.clone(),
                        max_sat: Some(e.amount),
                        extra: vec![],
                        fetch_only: true,
                    });
                    let Some(bolt) = res.payment_request.filter(|_| res.ok) else {
                        return e.done("Could not get an invoice for that Lightning address.");
                    };
                    bolt
                }
                Target::Invoice(bolt) => bolt.clone(),
                _ => unreachable!(),
            };
            let decoded = lightning::decode_invoice(&lightning::Invoice {
                bolt11: bolt.clone(),
            });
            let Some(hash) = decoded
                .payment_hash
                .filter(|_| decoded.valid && decoded.amount_msat == Some(e.amount * 1000))
            else {
                return e.done("The invoice amount does not match the tip.");
            };
            if let Some(link) = record::<Value>("invoices", &format!("{}:{hash}", bot.id)) {
                if bot.banned.contains(string(&link, "recipient")) {
                    return e.done("This recipient is blocked.");
                }
                if link["walletId"] == sender_wallet {
                    return e.done("Choose a different recipient.");
                }
            }
            e.hash = hash;
            bolt
        }
    };
    // Persist the payment hash before the only call that can debit this command.
    e.reply = e.pending_text();
    e.write("checking", clock + 60);
    let response = host::pay_invoice(&host::PayRequest {
        wallet_id: sender_wallet,
        payment_request,
        max_sat: Some(e.amount),
        description: description.into(),
        extra: vec![("source_id".into(), e.id.clone())],
    });
    if !response.ok || response.pending {
        return e.reply;
    }
    if response.success {
        return e.confirm(bot, false);
    }
    e.done("The tip failed.")
}
pub fn paid(bot: &Bot, v: &Value) {
    if v["extension"] != "nostrtipbot" || v["status"] != "success" || v["pending"] == true {
        return;
    }
    let hash = string(v, "paymentHash");
    let Some(link) = record::<Value>("invoices", &format!("{}:{hash}", bot.id)) else {
        return;
    };
    if link["notify"] != true
        || link["walletId"] != v["walletId"]
        || link["command"] != v["extra"]["source_id"]
    {
        return;
    }
    let Some(row) = get("commands", string(&link, "command")) else {
        return;
    };
    if row["status"] != "awaiting" {
        return;
    }
    let mut e: Entry = decode(string(&row, "value_json"));
    if e.hash == hash && e.name == "invoice" {
        e.notice = Some(format!("Your invoice for {} sats was paid.", e.amount));
        e.write("notify", 0);
    }
}
pub fn ack_receipt(id: &str, event: &str, url: &str, relays: &[String]) {
    let Some(row) = get("commands", id) else {
        return;
    };
    if row["status"] != "tip-receipt" {
        return;
    }
    let mut e: Entry = decode(string(&row, "value_json"));
    if e.gift.as_ref().is_none_or(|g| g["id"] != event) {
        return;
    }
    e.acked.insert(url.into());
    if relays.iter().all(|r| e.acked.contains(r)) {
        e.gift = None;
        e.write("done", 0);
    } else {
        e.write("tip-receipt", row["next_check"].as_u64().unwrap_or(0));
    }
}
pub fn maintain(bot: &mut Bot) {
    let clock = now();
    let stages = [
        "checking",
        "notify",
        "awaiting",
        "processing",
        "tip-receipt",
    ];
    for n in 0..stages.len() {
        let idx = (bot.payment_cursor + n) % stages.len();
        let stage = stages[idx];
        let Some(row) = page("commands", json!({"status":stage}), "next_check", 1, 0, "")
            .0
            .into_iter()
            .next()
        else {
            continue;
        };
        if row["next_check"].as_u64().unwrap_or(0) > clock {
            continue;
        }
        bot.payment_cursor = (idx + 1) % stages.len();
        bot.save();
        let mut e: Entry = decode(string(&row, "value_json"));
        match stage {
            "processing" => {
                e.reply = INTERRUPTED.into();
                e.notice = Some(e.reply.clone());
                e.write("notify", 0);
            }
            "notify" => {
                e.write("notify", clock + 60);
                if bot.banned.contains(&e.sender) || notice(bot, &e) {
                    e.notice = None;
                    e.write("done", 0);
                }
            }
            "tip-receipt" => receipt(bot, &mut e, clock),
            "awaiting" => {
                e.write("awaiting", clock + 600);
                let s = refresh(&e);
                if s.payment_hash == e.hash && !s.pending {
                    if s.success {
                        e.notice = Some(format!("Your invoice for {} sats was paid.", e.amount));
                        e.write("notify", 0);
                    } else {
                        e.write("done", 0);
                    }
                }
            }
            _ => {
                e.missed_checks += 1;
                let next = clock + (u64::from(e.checks.max(1)) * 60).min(3600);
                if e.missed_checks >= 3 {
                    e.reply = format!(
                        "Could not confirm your tip. Ask the operator to check payment {} before trying again.",
                        e.hash
                    );
                    e.notice = Some(e.reply.clone());
                    e.write("notify", 0);
                } else {
                    e.write("checking", next);
                }
                let s = refresh(&e);
                if s.payment_hash == e.hash {
                    if s.pending {
                        e.missed_checks = 0;
                        e.checks = e.checks.saturating_add(1);
                        e.reply = e.pending_text();
                        e.notice = None;
                        e.write("checking", next);
                    } else if s.success {
                        e.confirm(bot, true);
                    } else {
                        e.reply = "The tip failed.".into();
                        e.notice = Some(e.reply.clone());
                        e.write("notify", 0);
                    }
                }
            }
        }
        return;
    }
}
fn refresh(e: &Entry) -> host::RefreshPaymentResponse {
    host::refresh_payment(&host::RefreshPaymentRequest {
        wallet_id: e.wallet_id.clone(),
        checking_id: e.hash.clone(),
    })
}
fn notice(bot: &mut Bot, e: &Entry) -> bool {
    let urls = e
        .origins
        .iter()
        .filter(|r| bot.relays.contains(r))
        .cloned()
        .collect::<Vec<_>>();
    if urls.is_empty() {
        return false;
    }
    let command = format!("settled:{}", e.event);
    let slot = if let Some(item) = bot.outgoing.iter().find(|i| i.command == command) {
        item.slot
    } else {
        if bot.outgoing.len() >= 256 {
            return false;
        }
        let gift = wrap(
            json!({"kind":14,"created_at":now(),"content":e.notice,"tags":[["p",e.sender],["e",e.event,"","reply",e.sender]]}),
            &bot.secret,
            &e.sender,
        );
        crate::delivery::enqueue(
            bot,
            &gift,
            Outgoing {
                command,
                recipient: Some(e.sender.clone()),
                ..Default::default()
            },
            &urls,
        )
    };
    bot.save();
    for url in urls {
        crate::delivery::publish(bot, &url, slot);
    }
    true
}
fn receipt(bot: &mut Bot, e: &mut Entry, clock: u64) {
    let Some(person) = e.recipient.clone() else {
        return;
    };
    let urls = bot
        .relays
        .iter()
        .filter(|r| !e.acked.contains(*r))
        .cloned()
        .collect::<Vec<_>>();
    if bot.banned.contains(&person) || (!bot.relays.is_empty() && urls.is_empty()) {
        e.gift = None;
        e.write("done", 0);
        return;
    }
    e.write("tip-receipt", clock + 60);
    if !urls.iter().any(|r| bot.sockets.contains_key(r)) {
        return;
    }
    if let Some(item) = bot
        .outgoing
        .iter()
        .find(|o| o.receipt.as_ref() == Some(&e.id) && o.expires > clock)
    {
        e.write("tip-receipt", item.expires);
        return;
    }
    if bot.outgoing.len() >= 256 {
        return;
    }
    if e.gift.is_none() {
        let row = get("wallets", &format!("{}:{}", bot.id, e.sender)).unwrap_or_default();
        let name = if string(&row, "name").is_empty() {
            encode("npub", &e.sender)
        } else {
            string(&row, "name").into()
        };
        e.gift = Some(wrap(
            json!({"kind":14,"created_at":clock,"tags":[["p",person]],"content":format!("{name} sent you {}.",e.amount_text)}),
            &bot.secret,
            &person,
        ));
        e.write("tip-receipt", clock + 60);
    }
    let slot = crate::delivery::enqueue(
        bot,
        e.gift.as_ref().unwrap(),
        Outgoing {
            recipient: Some(person),
            receipt: Some(e.id.clone()),
            ..Default::default()
        },
        &urls,
    );
    bot.save();
    e.write("tip-receipt", clock + 900);
    for url in urls {
        crate::delivery::publish(bot, &url, slot);
    }
}
