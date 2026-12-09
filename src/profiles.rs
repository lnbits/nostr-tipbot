use crate::{
    bot::{Bot, Lookup, Profile},
    events::Event,
    identifiers,
    store::*,
};
use serde_json::{Value, json};
pub fn clean(value: &Value) -> Option<Profile> {
    let p: Profile = serde_json::from_value(value.clone()).ok()?;
    if p.name.chars().count() > 120 || p.about.chars().count() > 2000 || p.picture.len() > 2048 {
        return None;
    }
    let picture = p.picture.trim();
    if !picture.is_empty() {
        let (scheme, rest) = picture.split_once("://")?;
        let origin = rest.split(['/', '?', '#']).next()?;
        let host = origin.split_once(':').map_or(Some(origin), |(h, p)| {
            p.parse::<u16>().ok().filter(|n| *n != 0).map(|_| h)
        })?;
        if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
            || host.is_empty()
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            || picture
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        {
            return None;
        }
    }
    Some(Profile {
        name: p.name.trim().into(),
        about: p.about.trim().into(),
        picture: picture.into(),
    })
}
pub fn register(bot: &Bot, key: &str) {
    let id = format!("{}:{key}", bot.id);
    if get("wallets", &id).is_none() {
        put(
            "wallets",
            json!({"id":id,"wallet_id":"","npub":encode("npub",key),"manual_only":true}),
        );
    }
}
pub fn block(bot: &mut Bot, v: &Value) -> Result<Value, String> {
    let (key, on) = string(v, "npub")
        .to_ascii_lowercase()
        .starts_with("npub1")
        .then(|| identifiers::pubkey(string(v, "npub")))
        .flatten()
        .zip(v["blocked"].as_bool())
        .ok_or("Enter a valid user npub.")?;
    if on {
        register(bot, &key);
        bot.banned.insert(key);
    } else {
        bot.banned.remove(&key);
    }
    bot.save();
    if on && !bot.relays.is_empty() {
        start(bot);
    }
    Ok(bot.state())
}
pub fn users(bot: &Bot, v: &Value) -> Result<Value, String> {
    let bad = "Invalid user list filter or page.";
    let offset = v
        .get("offset")
        .map_or(Some(0), Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(bad)?;
    let limit = v
        .get("limit")
        .map_or(Some(20), Value::as_u64)
        .filter(|v| (1..=32).contains(v))
        .ok_or(bad)? as u32;
    let search = v
        .get("search")
        .map_or(Some(""), Value::as_str)
        .filter(|s| s.len() <= 200)
        .ok_or(bad)?
        .trim()
        .to_lowercase();
    let blocked = v
        .get("blockedOnly")
        .map_or(Some(false), Value::as_bool)
        .ok_or(bad)?;
    let mut users = vec![];
    let next = if blocked {
        let mut i = offset as usize;
        for key in bot.banned.iter().skip(i).take(32) {
            i += 1;
            if let Some(row) = get("wallets", &format!("{}:{key}", bot.id)) {
                if string(&row, "name").to_lowercase().contains(&search)
                    || string(&row, "npub").contains(&search)
                {
                    users.push(json!({"name":row["name"],"npub":row["npub"],"blocked":true}));
                }
            }
            if users.len() == limit as usize {
                break;
            }
        }
        (i < bot.banned.len()).then_some(i as u64)
    } else {
        let (rows, total) = page("wallets", json!({}), "id", limit, offset, &search);
        let seen = u64::from(offset) + rows.len() as u64;
        for row in rows {
            let blocked = string(&row, "id")
                .split_once(':')
                .is_some_and(|(_, key)| bot.banned.contains(key));
            users.push(json!({"name":row["name"],"npub":row["npub"],"blocked":blocked}));
        }
        (seen < total).then_some(seen)
    };
    Ok(json!({"users":users,"next":next}))
}
fn prepare(bot: &mut Bot) {
    let clock = now();
    if bot.relays.is_empty() || bot.lookup.as_ref().is_some_and(|l| l.until > clock) {
        return;
    }
    let mut authors = vec![];
    for row in page("wallets", json!({}), "lookup_after", 8, 0, "").0 {
        if row["lookup_after"].as_u64().unwrap_or(0) > clock {
            break;
        }
        if let Some((_, key)) = string(&row, "id").split_once(':') {
            authors.push(key.to_owned());
            put(
                "wallets",
                json!({"id":row["id"],"wallet_id":row["wallet_id"],"lookup_after":clock+21600}),
            );
        }
    }
    bot.lookup = None;
    if !authors.is_empty() {
        bot.lookup_seq += 1;
        bot.lookup = Some(Lookup {
            id: format!("users-{}", bot.lookup_seq),
            authors,
            relays: bot.relays.clone(),
            until: clock + 300,
        });
    }
}
pub fn start(bot: &mut Bot) {
    if !bot.running && !bot.profile_job {
        crate::settings::profile_job(bot, true);
    }
    prepare(bot);
    bot.save();
    if bot.running {
        for url in bot.relays.clone() {
            send_metadata(bot, &url, false);
        }
    }
}
pub fn send_metadata(bot: &mut Bot, url: &str, force: bool) {
    let Some(socket) = bot.sockets.get_mut(url) else {
        return;
    };
    if bot.publish_to.iter().any(|r| r == url) && !bot.profile_event.is_null() {
        send(&socket.id, json!(["EVENT", bot.profile_event]));
    }
    let lookup = bot
        .lookup
        .as_ref()
        .filter(|l| l.relays.iter().any(|r| r == url));
    let sub = lookup.map(|l| l.id.clone());
    if let Some(old) = socket.lookup.as_ref().filter(|v| Some(*v) != sub.as_ref()) {
        send(&socket.id, json!(["CLOSE", old]));
    }
    if let Some(l) = lookup.filter(|_| force || socket.lookup != sub) {
        let mut frame = vec![json!("REQ"), json!(l.id)];
        frame.extend(
            l.authors
                .iter()
                .map(|author| json!({"kinds":[0],"authors":[author],"limit":1})),
        );
        send(&socket.id, json!(frame));
    }
    if socket.lookup != sub {
        socket.lookup = sub;
        bot.save();
    }
}
pub fn maintain(bot: &mut Bot) {
    if !bot.running && bot.publish_to.is_empty() && bot.lookup.is_none() && bot.sockets.is_empty() {
        return;
    }
    crate::delivery::prune(bot);
    crate::delivery::clean_envelopes();
    prepare(bot);
    if !bot.running {
        let pending: Vec<_> = bot
            .relays
            .iter()
            .filter(|url| {
                bot.publish_to.contains(url)
                    || bot.lookup.as_ref().is_some_and(|l| l.relays.contains(url))
            })
            .cloned()
            .collect();
        crate::relays::retire(bot, &pending);
        crate::relays::close_retired();
        if let Some(url) = pending.get(bot.meta_cursor % pending.len().max(1)) {
            bot.meta_cursor = bot.meta_cursor.wrapping_add(1);
            bot.save();
            crate::relays::connect(bot, url, None);
        }
    } else {
        for url in bot.relays.clone() {
            send_metadata(bot, &url, false);
        }
    }
    bot.save();
}
pub fn receive(bot: &Bot, event: &Event) {
    if !bot
        .lookup
        .as_ref()
        .is_some_and(|l| l.authors.contains(&event.pubkey))
    {
        return;
    }
    let id = format!("{}:{}", bot.id, event.pubkey);
    let Some(row) = get("wallets", &id) else {
        return;
    };
    let previous = row["profile_at"].as_u64().unwrap_or(0);
    if previous > event.created_at
        || (previous == event.created_at
            && !string(&row, "profile_id").is_empty()
            && string(&row, "profile_id") <= event.id.as_str())
    {
        return;
    }
    let Some(profile) = metadata(event) else {
        return;
    };
    let name = display(&profile);
    put(
        "wallets",
        json!({"id":id,"wallet_id":row["wallet_id"],"name":name,"picture":string(&profile,"picture").chars().take(2048).collect::<String>(),"about":string(&profile,"about").chars().take(2000).collect::<String>(),"profile_at":event.created_at,"profile_id":event.id,"lookup_after":9_007_199_254_740_991u64}),
    );
}
pub fn metadata(e: &Event) -> Option<Value> {
    if e.kind != 0 || e.content.len() > 16000 || !crate::chat::verified(e) {
        return None;
    }
    serde_json::from_str::<Value>(&e.content)
        .ok()
        .filter(|v| v.is_object())
}
pub fn display(value: &Value) -> String {
    ["display_name", "name"]
        .iter()
        .map(|k| string(value, k).trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect()
}
