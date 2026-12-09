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
        put(
            "commands",
            json!({"id":self.id,"status":status,"next_check":next,"value_json":stringify(self)}),
        );
    }
    fn done(&mut self, reply: &str) -> String {
        self.reply = reply.into();
        self.write("done", 0);
        self.reply.clone()
    }
    fn confirm(&mut self, bot: &Bot, notify: bool) -> String {
        let text = money::amount_text(
            self.amount,
            self.fiat
                .as_ref()
                .map(|(currency, amount)| (currency.as_str(), amount.as_str())),
        );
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
    fn pending_text(&self) -> String {
        format!(
            "Checking your {} sat tip. I’ll DM you the result.",
            self.amount
        )
    }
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
    match cmd {
        Command::Balance => e.name = "balance".into(),
        Command::Invoice(n) => {
            e.name = "invoice".into();
            e.amount = *n;
        }
        Command::Tip { target, amount, .. } => {
            e.name = "tip".into();
            if let Target::Person(person) = target {
                if bot.banned.contains(person) {
                    return "This recipient is blocked.".into();
                }
                if person == &event.pubkey {
                    return "Choose a different recipient.".into();
                }
                e.recipient = Some(person.clone());
            }
            match amount {
                Amount::Sats(n) => e.amount = *n,
                Amount::Encoded => {}
                Amount::Fiat(cur, val) => {
                    if !currencies::list_currencies().currencies.contains(cur) {
                        return e.done(&format!("Unsupported currency: {cur}."));
                    }
                    let rate = currencies::rate(&currencies::Code {
                        currency: cur.clone(),
                    })
                    .rate;
                    if !rate.is_finite() || rate <= 0.0 {
                        return e.done(&format!("Exchange rate unavailable for {cur}."));
                    }
                    let Some(n) = money::fiat_sats(val, rate) else {
                        return e.done("Choose an amount between 1 sat and the supported maximum.");
                    };
                    e.amount = n;
                    e.fiat = Some((cur.clone(), val.clone()));
                }
            }
        }
        _ => unreachable!("Only wallet commands are dispatched here"),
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
    if matches!(cmd, Command::Invoice(_)) {
        let inv = invoice(
            bot,
            &e,
            &e.sender,
            &sender_wallet,
            "Nostr Tipbot deposit",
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
    if matches!(cmd, Command::Balance) {
        return e.done(&format!("Your balance: {balance} sats."));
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
        Target::Person(key) => {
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
