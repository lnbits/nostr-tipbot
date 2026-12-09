use crate::{
    bot::{Bot, Outgoing},
    events::Event,
    store::*,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn body_key(bot: &Bot, slot: usize) -> String {
    format!("{}:outgoing:{slot}", bot.id)
}
pub fn enqueue(bot: &mut Bot, event: &Value, mut entry: Outgoing, urls: &[String]) -> usize {
    let used = bot.outgoing.iter().map(|o| o.slot).collect::<BTreeSet<_>>();
    let slot = (0..=used.len())
        .find(|s| !used.contains(s))
        .expect("A free slot exists");
    save_record("messages", &body_key(bot, slot), event);
    entry.slot = slot;
    entry.id = string(event, "id").into();
    entry.expires = now() + 900;
    entry.delivery = urls.iter().map(|r| (r.clone(), json!(false))).collect();
    bot.outgoing.push(entry);
    slot
}
pub fn prune(bot: &mut Bot) {
    let clock = now();
    let id = bot.id.clone();
    let mut removed = 0;
    bot.outgoing.retain(|o| {
        if o.expires > clock || removed >= 8 {
            return true;
        }
        delete("messages", &format!("{id}:outgoing:{}", o.slot));
        removed += 1;
        false
    });
    bot.seen.retain(|_, at| *at > clock);
}
fn destination<'a>(bot: &'a Bot, url: &str, item: &Outgoing) -> Option<&'a str> {
    let s = bot.sockets.get(url)?;
    if let Some(reader) = s.reader.as_ref()
        && item
            .group
            .as_ref()
            .and_then(|g| bot.groups.get(g))
            .is_some_and(|g| g.key == reader.key)
    {
        return reader.authenticated.then_some(&reader.id);
    }
    Some(&s.id)
}
pub fn publish(bot: &Bot, url: &str, slot: usize) {
    let Some(o) = bot.outgoing.iter().find(|i| i.slot == slot) else {
        return;
    };
    if o.expires <= now() || o.recipient.as_ref().is_some_and(|k| bot.banned.contains(k)) {
        return;
    }
    let Some(id) = destination(bot, url, o) else {
        return;
    };
    if let Some(event) = record::<Value>("messages", &body_key(bot, slot))
        && event["id"] == o.id
    {
        send(id, json!(["EVENT", event]));
    }
}
pub fn retry(bot: &mut Bot) {
    let clock = now();
    prune(bot);
    if !bot.retry_incoming {
        let mut pending = vec![];
        for (i, item) in bot.outgoing.iter().enumerate() {
            if item.expires <= clock {
                continue;
            }
            for (url, acked) in &item.delivery {
                if acked == false
                    && destination(bot, url, item).is_some()
                    && item.retries.get(url).is_none_or(|(_, at)| *at <= clock)
                {
                    pending.push((i, url.clone()));
                }
            }
        }
        if !pending.is_empty() {
            let index = bot.retry_cursor % pending.len();
            let (i, url) = &pending[index];
            let item = &mut bot.outgoing[*i];
            let retry = item.retries.entry(url.clone()).or_default();
            retry.0 += 1;
            retry.1 = clock + 60 * (1 << (retry.0 - 1));
            if retry.0 >= 4 {
                item.delivery.insert(url.clone(), json!("failed"));
            }
            let slot = item.slot;
            bot.retry_cursor = index + 1;
            bot.retry_incoming = true;
            bot.save();
            publish(bot, url, slot);
            return;
        }
    }
    bot.retry_incoming = false;
    bot.save();
    let Some(mut row) = page(
        "envelopes",
        json!({"pending":true,"generation":bot.generation}),
        "expires",
        1,
        0,
        "",
    )
    .0
    .into_iter()
    .next() else {
        return;
    };
    let attempts = row["attempts"].as_u64().unwrap_or(0);
    if row["expires"].as_u64().unwrap_or(0) <= clock
        || attempts >= 2
        || !bot.relays.iter().any(|r| r == string(&row, "origin"))
    {
        finish(row, attempts >= 2);
        return;
    }
    row["attempts"] = json!(attempts + 1);
    put("envelopes", row.clone());
    if let Some(event) = record::<Event>("messages", string(&row, "id")) {
        crate::chat::gift(bot, &event, string(&row, "origin"));
        finish(row, false);
    } else {
        finish(row, true);
    }
}
fn finish(mut row: Value, failed: bool) {
    let stored = row["pending"] == true;
    row["pending"] = json!(false);
    row["failed"] = json!(failed);
    put("envelopes", row.clone());
    if stored {
        delete("messages", string(&row, "id"));
    }
}
fn drop_row(row: &Value) {
    let id = string(row, "id");
    delete("messages", id);
    delete("envelopes", id);
}
pub fn clean_envelopes() {
    let clock = now();
    for row in page("envelopes", json!({}), "expires", 8, 0, "").0 {
        if row["expires"].as_u64().unwrap_or(0) > clock {
            break;
        }
        drop_row(&row);
    }
}
pub fn accept(bot: &mut Bot, event: &Event, url: &str) {
    let id = format!("{}:{}:{url}", bot.public, event.id);
    let clock = now();
    let existing = get("envelopes", &id);
    if existing.as_ref().is_some_and(|row| {
        row["generation"] == bot.generation
            && row["expires"].as_u64().unwrap_or(0) > clock
            && row["attempts"].as_u64().unwrap_or(0) > 0
    }) {
        return;
    }
    if !crate::chat::verified(event) {
        return;
    }
    if existing.is_none() && page("envelopes", json!({}), "expires", 0, 0, "").1 >= 256 {
        let Some(old) = page("envelopes", json!({}), "expires", 1, 0, "")
            .0
            .into_iter()
            .next()
        else {
            return;
        };
        if old["expires"].as_u64().unwrap_or(0) > clock {
            return;
        }
        drop_row(&old);
    }
    let pending = page(
        "envelopes",
        json!({"pending":true,"generation":bot.generation}),
        "expires",
        0,
        0,
        "",
    )
    .1 < 24;
    let mut row = json!({"id":id,"generation":bot.generation,"origin":url,"expires":clock+900,"pending":pending,"attempts":0,"failed":!pending});
    if pending {
        put("envelopes", row.clone());
        save_record("messages", &id, event);
    }
    row["attempts"] = json!(1);
    put("envelopes", row.clone());
    crate::chat::gift(bot, event, url);
    finish(row, false);
}
