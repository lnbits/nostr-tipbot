use crate::{
    bot::{Bot, Reader, Socket},
    lnbits::extension::{host, nostr},
    store::*,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize, Default)]
struct Session {
    groups: BTreeMap<String, bool>,
    auth: BTreeMap<String, Auth>,
    challenge: String,
}
#[derive(Serialize, Deserialize)]
enum Auth {
    Pending { id: String, after: u64 },
    Accepted,
    Separate,
}
fn session(id: &str) -> Session {
    record("relay_sessions", id).unwrap_or_default()
}
fn persist(id: &str, s: &Session) {
    save_record("relay_sessions", id, s);
}
fn queue_close(id: &str) {
    if !id.is_empty() {
        put(
            "relay_sessions",
            json!({"id":id,"closing":true,"value_json":""}),
        );
    }
}
pub fn close_retired() {
    for row in page("relay_sessions", json!({"closing":true}), "id", 32, 0, "").0 {
        let id = string(&row, "id");
        delete("relay_sessions", id);
        host::websocket_close(&host::Connection {
            connection_id: id.into(),
        });
    }
}
pub fn retire(bot: &mut Bot, keep: &[String]) {
    for url in bot
        .sockets
        .keys()
        .cloned()
        .chain(bot.relays.iter().cloned())
        .collect::<BTreeSet<_>>()
    {
        if keep.contains(&url) {
            continue;
        }
        if let Some(s) = bot.sockets.remove(&url) {
            queue_close(&s.id);
            if let Some(r) = s.reader {
                queue_close(&r.id);
            }
        }
        delete("relay_sessions", &format!("retry:{url}"));
    }
    bot.save();
}
pub fn debug(message: String) {
    host::log(&host::LogRequest {
        level: "debug".into(),
        message: format!("Relay recovery {message}"),
    });
}
fn hostname(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or("")
}
fn open(bot: &Bot, url: &str, group: bool, scheduled: Option<u64>) -> Option<String> {
    let mut retries = bot.retry(url);
    let last = if group {
        retries.group
    } else {
        retries.primary
    };
    let attempt = last.reserve(now(), scheduled)?;
    if group {
        retries.group = attempt;
    } else {
        retries.primary = attempt;
    }
    bot.save_retry(url, &retries);
    let name = if group {
        format!("group:{}", bot.sockets.get(url)?.id)
    } else {
        url.into()
    };
    debug(format!(
        "open {}relay={}",
        if group { "group " } else { "" },
        hostname(url)
    ));
    let id = host::websocket_open(&host::OpenRequest {
        url: url.into(),
        name: Some(name),
    })
    .connection_id;
    if group {
        retries.group = last.connected();
    } else {
        retries.primary = last.connected();
    }
    bot.save_retry(url, &retries);
    Some(id)
}
pub fn connect(bot: &mut Bot, url: &str, scheduled: Option<u64>) {
    debug(format!("prepare relay={}", hostname(url)));
    let Some(id) = open(bot, url, false, scheduled) else {
        return;
    };
    if bot.sockets.get(url).is_none_or(|s| s.id != id) {
        if let Some(old) = bot.sockets.remove(url) {
            delete("relay_sessions", &old.id);
            if let Some(r) = old.reader {
                queue_close(&r.id);
            }
        }
        bot.sockets.insert(
            url.into(),
            Socket {
                id: id.clone(),
                resubscribe: true,
                ..Default::default()
            },
        );
        bot.save();
    }
    if bot.running {
        if bot.sockets[url].resubscribe {
            debug(format!("subscribe relay={}", hostname(url)));
            subscribe(bot, url);
            send(&id, json!(["EVENT", bot.advertisement]));
            bot.sockets.get_mut(url).unwrap().resubscribe = false;
            bot.save();
        }
        debug(format!(
            "sync groups relay={} groups={}",
            hostname(url),
            bot.groups.len()
        ));
        sync_groups(bot, url);
        if let Some(reader) = bot.sockets[url].reader.clone()
            && let Some(reader_id) = open(bot, url, true, scheduled)
            && reader_id != reader.id
        {
            bot.sockets.get_mut(url).unwrap().reader = Some(Reader {
                key: reader.key.clone(),
                id: reader_id.clone(),
                ..Default::default()
            });
            bot.save();
            subscribe_group(&reader_id, &reader.key);
        }
    }
    crate::profiles::send_metadata(bot, url, false);
}
pub fn subscribe(bot: &Bot, url: &str) {
    if !bot.running {
        return;
    }
    let id = &bot.sockets[url].id;
    send(
        id,
        json!(["REQ","chat",{"kinds":[1059],"#p":[bot.public],"limit":64}]),
    );
    if !bot.rooms.is_empty() {
        send(
            id,
            json!(["REQ","rooms",{"kinds":[9],"#a":bot.rooms,"since":bot.since.max(now().saturating_sub(900)),"limit":64}]),
        );
    }
}
fn subscribe_group(id: &str, key: &str) {
    send(
        id,
        json!(["REQ",key,{"kinds":[1059],"#p":[key],"since":now().saturating_sub(3*86400),"limit":100}]),
    );
}
fn group_profiles(bot: &Bot, id: &str) {
    let authors: Vec<_> = bot
        .groups
        .iter()
        .filter(|(_, g)| g.active())
        .map(|(key, _)| key)
        .collect();
    if authors.is_empty() {
        send(id, json!(["CLOSE", "group-profiles"]));
    } else {
        send(
            id,
            json!(["REQ","group-profiles",{"kinds":[0],"authors":authors,"limit":authors.len()}]),
        );
    }
}
pub fn sync_connected(bot: &mut Bot, origin: Option<&str>) {
    let urls = bot
        .sockets
        .keys()
        .filter(|url| bot.relays.len() <= 3 || Some(url.as_str()) == origin)
        .cloned()
        .collect::<Vec<_>>();
    for url in urls {
        sync_groups(bot, &url);
    }
}
fn sync_groups(bot: &mut Bot, url: &str) {
    let socket = bot.sockets.get_mut(url).unwrap();
    let id = socket.id.clone();
    let mut sess = session(&id);
    let wanted: BTreeSet<_> = bot
        .groups
        .values()
        .filter(|g| g.active())
        .map(|g| g.key.clone())
        .collect();
    if socket
        .reader
        .as_ref()
        .is_some_and(|r| !wanted.contains(&r.key))
    {
        queue_close(&socket.reader.take().unwrap().id);
    }
    let mut changed = false;
    sess.groups.retain(|key, _| {
        if wanted.contains(key) {
            true
        } else {
            send(&id, json!(["CLOSE", key]));
            sess.auth.remove(key);
            changed = true;
            false
        }
    });
    for key in &wanted {
        if matches!(sess.auth.get(key), Some(Auth::Separate)) {
            if socket.reader.is_none() {
                socket.reader = Some(Reader {
                    key: key.clone(),
                    ..Default::default()
                });
            }
            continue;
        }
        if sess.groups.get(key) != Some(&true) {
            subscribe_group(&id, key);
            sess.groups.insert(key.clone(), true);
            changed = true;
        }
    }
    if changed {
        group_profiles(bot, &id);
        persist(&id, &sess);
    }
    bot.save();
    authenticate(bot, url, &mut sess);
}
fn auth_event(url: &str, challenge: &str, secret: &str) -> Value {
    let ev = nostr::build_auth_event(&nostr::Challenge {
        relay: url.into(),
        challenge: challenge.into(),
    });
    decode(
        &nostr::sign_event(&nostr::SignedInput {
            event_json: ev.event_json,
            private_key: secret.into(),
        })
        .event_json,
    )
}
fn authenticate(bot: &Bot, url: &str, s: &mut Session) {
    if s.challenge.is_empty() {
        return;
    }
    let keys = std::iter::once(bot.public.as_str())
        .chain(s.groups.keys().map(String::as_str))
        .collect::<Vec<_>>();
    let clock = now();
    let Some(key) = keys
        .iter()
        .copied()
        .find(|k| !s.auth.contains_key(*k))
        .or_else(|| {
            keys.iter()
                .copied()
                .find(|k| matches!(s.auth.get(*k),Some(Auth::Pending{after,..}) if *after<=clock))
        })
    else {
        return;
    };
    let secret = if key == bot.public {
        &bot.secret
    } else {
        let Some(group) = bot.groups.values().find(|g| g.active() && g.key == key) else {
            return;
        };
        &group.secret
    };
    let event = auth_event(url, &s.challenge, secret);
    let id = &bot.sockets[url].id;
    s.auth.insert(
        key.into(),
        Auth::Pending {
            id: string(&event, "id").into(),
            after: clock + 60,
        },
    );
    persist(id, s);
    send(id, json!(["AUTH", event]));
}
fn safe_reason(reason: &str) -> String {
    let mut parts = Vec::new();
    let mut words = reason.split_whitespace();
    while let Some(word) = words.next() {
        let lower = word.to_ascii_lowercase();
        let label = lower.trim_end_matches([':', '=']);
        let sensitive = |key: &str| {
            matches!(
                key,
                "bearer"
                    | "token"
                    | "secret"
                    | "password"
                    | "authorization"
                    | "api_key"
                    | "api-key"
                    | "apikey"
            )
        };
        if sensitive(label) {
            if words
                .clone()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("bearer") || s == "=" || s == ":")
            {
                words.next();
            }
            words.next();
            parts.push("[redacted]".to_string());
        } else if word.len() >= 32
            || lower.contains("://")
            || lower
                .split_once([':', '='])
                .is_some_and(|(key, _)| sensitive(key))
        {
            parts.push("[redacted]".into());
        } else {
            parts.push(word.chars().filter(|c| !c.is_control()).collect());
        }
    }
    parts.join(" ").chars().take(160).collect()
}
fn warn(url: &str, operation: &str, reason: &str) {
    let endpoint = url.split('/').nth(2).unwrap_or("");
    let text = safe_reason(reason);
    host::log(&host::LogRequest {
        level: "warning".into(),
        message: format!("wss://{endpoint} {operation}: {text}"),
    });
}
fn auth_result(
    bot: &mut Bot,
    url: &str,
    s: &mut Session,
    tag: &str,
    accepted: bool,
    reason: &str,
) -> bool {
    let Some(key) = s
        .auth
        .iter()
        .find_map(|(k, a)| matches!(a,Auth::Pending{id,..} if id==tag).then(|| k.clone()))
    else {
        return false;
    };
    let id = bot.sockets[url].id.clone();
    if accepted {
        s.auth.insert(key.clone(), Auth::Accepted);
        if key == bot.public {
            subscribe(bot, url);
            if bot.running {
                send(&id, json!(["EVENT", bot.advertisement]));
                if !s.groups.is_empty() {
                    group_profiles(bot, &id);
                }
            }
            crate::profiles::send_metadata(bot, url, true);
        } else {
            s.groups.insert(key.clone(), true);
            subscribe_group(&id, &key);
        }
    } else {
        warn(
            url,
            if key == bot.public {
                "bot authentication rejected"
            } else {
                "group authentication rejected"
            },
            reason,
        );
        let reason = reason
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if key != bot.public
            && matches!(s.auth.get(&bot.public), Some(Auth::Accepted))
            && reason
                .strip_prefix("error:")
                .unwrap_or(&reason)
                .trim()
                .trim_end_matches(['.', '!'])
                == "already authenticated"
        {
            s.auth.insert(key.clone(), Auth::Separate);
            s.groups.insert(key.clone(), false);
            if bot.sockets[url].reader.is_none() {
                bot.sockets.get_mut(url).unwrap().reader = Some(Reader {
                    key: key.clone(),
                    ..Default::default()
                });
            }
            send(&id, json!(["CLOSE", key]));
        }
    }
    persist(&id, s);
    bot.save();
    authenticate(bot, url, s);
    true
}
fn rate_limited(reason: &str) -> bool {
    let s = reason.to_ascii_lowercase();
    s.contains("rate-limit") || s.contains("rate limit") || s.contains("too many requests")
}
pub fn frame(bot: &mut Bot, msg: &Value) {
    let id = string(msg, "connectionId");
    let Some(url) = bot
        .sockets
        .iter()
        .find(|(_, s)| {
            s.id == id
                || s.reader
                    .as_ref()
                    .is_some_and(|r| !r.id.is_empty() && r.id == id)
        })
        .map(|(k, _)| k.clone())
    else {
        return;
    };
    let reader = bot.sockets[&url].id != id;
    let closed = msg["type"] == "closed";
    let frame: Value = if closed {
        Value::Null
    } else {
        if msg["type"] != "message" {
            return;
        }
        let Some(text) = msg["text"].as_str().filter(|s| s.len() <= 32000) else {
            return;
        };
        let Ok(frame) = serde_json::from_str(text) else {
            return;
        };
        frame
    };
    let kind = frame[0].as_str().unwrap_or("");
    let key = frame[1].as_str().unwrap_or("");
    let reason = if closed {
        string(msg, "reason")
    } else {
        match kind {
            "OK" if frame[2] == false => frame[3].as_str(),
            "CLOSED" => frame[2].as_str(),
            "NOTICE" => frame[1].as_str(),
            _ => None,
        }
        .unwrap_or("")
    };
    if rate_limited(reason) {
        let mut r = bot.retry(&url);
        r.primary = r.primary.limited(now());
        r.group = Default::default();
        bot.save_retry(&url, &r);
        warn(&url, "rate limited", reason);
        let socket = bot.sockets.remove(&url).unwrap();
        for socket_id in std::iter::once(socket.id).chain(socket.reader.map(|r| r.id)) {
            if closed && socket_id == id {
                delete("relay_sessions", id);
            } else {
                queue_close(&socket_id);
            }
        }
        bot.save();
        close_retired();
        return;
    }
    if closed {
        if !matches!(msg["code"].as_u64(), None | Some(1000 | 1001)) {
            warn(&url, "connection closed", reason);
        }
        if reader {
            let r = bot.sockets.get_mut(&url).unwrap().reader.as_mut().unwrap();
            *r = Reader {
                key: r.key.clone(),
                ..Default::default()
            };
        } else {
            if let Some(r) = bot.sockets.remove(&url).unwrap().reader {
                queue_close(&r.id);
            }
            delete("relay_sessions", id);
        }
        bot.save();
        return;
    }
    if reader {
        reader_frame(bot, &url, &frame);
        return;
    }
    let mut s = session(id);
    if let Some(lookup) = bot
        .lookup
        .as_ref()
        .filter(|l| l.id == key && bot.sockets[&url].lookup.as_ref() == Some(&l.id))
    {
        if kind == "EVENT" {
            if let Ok(event) = serde_json::from_value(frame[2].clone()) {
                crate::profiles::receive(bot, &event);
            }
        } else if matches!(kind, "EOSE" | "CLOSED") {
            if kind == "EOSE" {
                send(id, json!(["CLOSE", lookup.id]));
                let l = bot.lookup.as_mut().unwrap();
                l.relays.retain(|r| r != &url);
                if l.relays.is_empty() {
                    bot.lookup = None;
                }
            }
            bot.sockets.get_mut(&url).unwrap().lookup = None;
            bot.save();
        }
        return;
    }
    if kind == "OK" && frame[2] == true && bot.profile_event["id"] == key {
        bot.publish_to.retain(|r| r != &url);
        bot.save();
        return;
    }
    if !bot.running && !matches!(kind, "AUTH" | "OK") {
        return;
    }
    match kind {
        "AUTH" if !key.is_empty() && key.len() <= 512 => {
            if s.challenge != key {
                s.challenge = key.into();
                s.auth.clear();
            }
            authenticate(bot, &url, &mut s);
        }
        "OK" if crate::identifiers::hex(key, 64) && frame[2].is_boolean() => {
            if !auth_result(bot, &url, &mut s, key, frame[2] == true, reason) {
                publication(bot, &url, key, frame[2] == true, reason);
            }
        }
        "CLOSED" => {
            let label = if key == "chat" {
                Some("DM")
            } else if key == "rooms" {
                Some("public room")
            } else if key == "group-profiles" {
                Some("profile")
            } else if s.groups.contains_key(key) {
                Some("private group")
            } else {
                None
            };
            if let Some(label) = label {
                warn(&url, &format!("{label} subscription closed"), reason);
            }
            if key == "chat" || key == "rooms" {
                bot.sockets.get_mut(&url).unwrap().resubscribe = true;
                bot.save();
            }
            if let Some(on) = s.groups.get_mut(key) {
                *on = false;
                persist(id, &s);
            }
        }
        "EVENT" => {
            let expected = match key {
                "chat" => Some(bot.public.as_str()),
                "rooms" | "group-profiles" => None,
                k if s.groups.contains_key(k) && !matches!(s.auth.get(k), Some(Auth::Separate)) => {
                    Some(k)
                }
                _ => return,
            };
            crate::chat::receive(bot, &url, key, expected.map(str::to_owned), &frame[2]);
        }
        _ => {}
    }
}
fn reader_frame(bot: &mut Bot, url: &str, frame: &Value) {
    let r = bot.sockets[url].reader.as_ref().unwrap().clone();
    let Some(group) = bot.groups.values().find(|g| g.active() && g.key == r.key) else {
        return;
    };
    let key = frame[1].as_str().unwrap_or("");
    match frame[0].as_str() {
        Some("AUTH") if !key.is_empty() && key.len() <= 512 && r.challenge != key => {
            let ev = auth_event(url, key, &group.secret);
            let e = bot.sockets.get_mut(url).unwrap().reader.as_mut().unwrap();
            e.challenge = key.into();
            e.proof = string(&ev, "id").into();
            e.authenticated = false;
            bot.save();
            send(&r.id, json!(["AUTH", ev]));
        }
        Some("OK") if !r.proof.is_empty() && r.proof == key => {
            let e = bot.sockets.get_mut(url).unwrap().reader.as_mut().unwrap();
            e.authenticated = frame[2] == true;
            e.proof.clear();
            bot.save();
            if frame[2] == true {
                subscribe_group(&r.id, &r.key);
            } else {
                warn(
                    url,
                    "group authentication rejected",
                    frame[3].as_str().unwrap_or(""),
                );
            }
        }
        Some("CLOSED") if r.key == key => warn(
            url,
            "private group subscription closed",
            frame[2].as_str().unwrap_or(""),
        ),
        Some("EVENT") if r.authenticated && r.key == key => {
            crate::chat::receive(bot, url, key, Some(r.key.clone()), &frame[2])
        }
        Some("OK")
            if r.authenticated
                && frame[2].is_boolean()
                && bot.outgoing.iter().any(|o| {
                    o.id == key
                        && o.group
                            .as_ref()
                            .and_then(|k| bot.groups.get(k))
                            .is_some_and(|g| g.key == r.key)
                }) =>
        {
            publication(
                bot,
                url,
                key,
                frame[2] == true,
                frame[3].as_str().unwrap_or(""),
            )
        }
        _ => {}
    }
}
fn publication(bot: &mut Bot, url: &str, id: &str, accepted: bool, reason: &str) {
    if !accepted {
        if bot.advertisement["id"] == id
            || bot.profile_event["id"] == id
            || bot.outgoing.iter().any(|i| i.id == id)
        {
            warn(url, "event publication rejected", reason);
        }
        return;
    }
    if let Some(item) = bot
        .outgoing
        .iter_mut()
        .find(|o| o.id == id && o.delivery.contains_key(url))
    {
        item.delivery.insert(url.into(), json!(true));
        item.retries.remove(url);
        if let Some(receipt) = &item.receipt {
            crate::wallets::ack_receipt(receipt, id, url, &bot.relays);
        }
        bot.save();
    }
}
