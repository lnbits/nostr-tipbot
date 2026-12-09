use crate::{
    bot::{Bot, Profile},
    identifiers::{self, relay_url, room_address},
    lnbits::extension::scheduler,
    store::*,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn set_job(bot: &Bot, handler: &str, id: Option<String>, relay: Option<&str>, enabled: bool) {
    let profile = handler == "maintain-profiles";
    scheduler::set_schedule(&scheduler::Settings {
        id: if handler == "maintain" {
            id
        } else {
            Some(format!("nostrtipbot-{}-{handler}", bot.id))
        },
        handler: handler.into(),
        enabled,
        scope: "user".into(),
        payload_json: relay.map_or_else(|| "{}".into(), |r| json!({"relay":r}).to_string()),
        timezone: "UTC".into(),
        cron_expression: if profile { "*/5 * * * *" } else { "* * * * *" }.into(),
    });
}
pub fn sync_jobs(bot: &mut Bot) {
    // Only a user invocation can change schedules. Its next state request can
    // resume if a host call stops this update midway.
    bot.jobs_dirty = true;
    bot.save();
    let rows: Vec<Value> = decode(
        &scheduler::list_schedules(&scheduler::ListRequest {
            scope: "user".into(),
            limit: 100,
            offset: 0,
        })
        .schedules_json,
    );
    let mut matched = BTreeSet::new();
    for row in rows.iter().filter(|j| j["handler"] == "maintain") {
        let payload: Value = decode(string(row, "payload_json"));
        let url = string(&payload, "relay");
        let id = string(row, "id");
        if bot.relays.iter().any(|r| r == url) && matched.insert(url.to_owned()) {
            if row["enabled"] != bot.running {
                set_job(bot, "maintain", Some(id.into()), Some(url), bot.running);
            }
        } else {
            if row["enabled"] == true {
                set_job(bot, "maintain", Some(id.into()), Some(url), false);
            }
            scheduler::delete_schedule(&scheduler::DeleteRequest {
                id: id.into(),
                scope: "user".into(),
            });
        }
    }
    for url in &bot.relays {
        if !matched.contains(url) {
            set_job(bot, "maintain", None, Some(url), bot.running);
        }
    }
    for job in ["retry-messages", "check-payments"] {
        set_job(bot, job, None, None, bot.running);
    }
    profile_job(
        bot,
        bot.running || !bot.publish_to.is_empty() || bot.lookup.is_some(),
    );
    bot.jobs_dirty = false;
    bot.save();
}
pub fn profile_job(bot: &mut Bot, on: bool) {
    set_job(bot, "maintain-profiles", None, None, on);
    bot.profile_job = on;
    bot.save();
}
pub fn running(bot: &mut Bot, input: &Value) -> Result<Value, String> {
    let on = input["running"].as_bool().ok_or("Choose Start or Stop.")?;
    if on && bot.relays.is_empty() {
        return Err("Save at least one relay first.".into());
    }
    if on && !bot.running {
        bot.since = now();
        for s in bot.sockets.values_mut() {
            s.resubscribe = true;
        }
    }
    if !on {
        stop(bot);
    } else {
        bot.running = true;
        bot.jobs_dirty = true;
        bot.save();
        sync_jobs(bot);
        let relay = bot.relays[0].clone();
        crate::relays::connect(bot, &relay, None);
    }
    Ok(bot.state())
}
fn stop(bot: &mut Bot) {
    if bot.running {
        bot.generation += 1;
    }
    bot.running = false;
    bot.jobs_dirty = true;
    for item in &mut bot.outgoing {
        item.expires = 0;
    }
    crate::delivery::prune(bot);
    crate::relays::retire(bot, &[]);
    bot.save();
    sync_jobs(bot);
    crate::relays::close_retired();
}
fn list(v: &Value, max: usize, parse: impl Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    let values = v.as_array()?;
    if values.len() > max {
        return None;
    }
    let mut out = vec![];
    for v in values {
        let value = parse(v.as_str()?)?;
        if !out.contains(&value) {
            out.push(value);
        }
    }
    Some(out)
}
pub fn settings(bot: &mut Bot, v: &Value) -> Result<Value, String> {
    if let Some(value) = v.get("resetRetry") {
        let url = value
            .as_str()
            .and_then(relay_url)
            .filter(|r| bot.relays.contains(r))
            .ok_or("Choose a configured relay.")?;
        let mut r = bot.retry(&url);
        let time = now();
        r.primary.reset(time);
        r.group.reset(time);
        bot.save_retry(&url, &r);
        return Ok(bot.state());
    }
    let previous = bot.relays.clone();
    let mut urls = previous.clone();
    if let Some(relays) = v.get("relays") {
        urls = list(relays, 16, relay_url)
            .ok_or("Enter up to 16 wss:// relay URLs (up to 128 characters each).")?;
    }
    if let Some(edit) = v.get("relay") {
        let url = edit["url"]
            .as_str()
            .and_then(relay_url)
            .ok_or("Choose a valid wss:// relay URL to add or remove.")?;
        let enabled = edit["enabled"]
            .as_bool()
            .filter(|_| v.get("relays").is_none())
            .ok_or("Choose a valid relay edit.")?;
        if enabled {
            if urls.contains(&url) {
                return Err("This relay is already configured.".into());
            }
            if urls.len() >= 16 {
                return Err("Enter up to 16 wss:// relay URLs.".into());
            }
            urls.push(url);
        } else {
            urls.retain(|r| r != &url);
        }
    }
    let rooms = match v.get("rooms") {
        Some(value) => list(value, 16, |r| room_address(r).then(|| r.into()))
            .ok_or("Enter up to 16 public room addresses in the form 34550:<owner hex>:<room>.")?,
        None => bot.rooms.clone(),
    };
    let profile = match v.get("profile") {
        Some(value) => Some(
            crate::profiles::clean(value)
                .ok_or("Enter a valid name, description, and HTTP or HTTPS picture URL.")?,
        ),
        None => None,
    };
    let secret = match v.get("nsec") {
        Some(value) if value != "" => Some(
            value
                .as_str()
                .and_then(identifiers::secret)
                .ok_or("Enter a valid nsec private key.")?,
        ),
        _ => None,
    };
    if let Some(banned) = v.get("banned") {
        bot.banned = list(banned, usize::MAX, |s| {
            s.to_ascii_lowercase()
                .starts_with("npub1")
                .then(|| identifiers::pubkey(s))
                .flatten()
        })
        .ok_or("Enter one valid npub per line.")?
        .into_iter()
        .collect();
        for key in &bot.banned {
            crate::profiles::register(bot, key);
        }
    }
    let changed_key = secret.as_ref().is_some_and(|s| s != &bot.secret);
    if changed_key {
        let secret = secret.unwrap();
        let key = public_key(&secret);
        crate::relays::retire(bot, &[]);
        bot.secret = secret;
        bot.npub = encode("npub", &key);
        bot.public = key;
        bot.since = now();
        bot.groups.clear();
        bot.retired.clear();
        bot.outgoing.clear();
        bot.seen.clear();
        bot.generation += 1;
        bot.lookup = None;
        bot.advertisement = Value::Null;
        bot.profile_event = Value::Null;
    }
    let relays_changed = urls != previous;
    for url in previous.iter().filter(|url| !urls.contains(url)) {
        delete("relay_sessions", &format!("retry:{url}"));
    }
    let rooms_changed = rooms != bot.rooms;
    bot.jobs_dirty |= relays_changed;
    bot.relays = urls.clone();
    bot.rooms = rooms;
    if changed_key || relays_changed {
        bot.advertise();
    }
    let publish = profile.is_some()
        && (profile.as_ref() != Some(&bot.profile) || bot.profile_event.is_null())
        || changed_key && bot.profile != Profile::default();
    if let Some(p) = profile {
        bot.profile = p;
    }
    if publish {
        let at = now().max(bot.profile_event["created_at"].as_u64().unwrap_or(0) + 1);
        bot.profile_event = sign(
            json!({"kind":0,"created_at":at,"content":stringify(&bot.profile),"tags":[]}),
            &bot.secret,
        );
        bot.publish_to = urls.clone();
    } else if !bot.profile_event.is_null() {
        bot.publish_to = urls
            .iter()
            .filter(|u| !previous.contains(*u) || bot.publish_to.contains(*u))
            .cloned()
            .collect();
    }
    if let Some(lookup) = &mut bot.lookup {
        lookup.relays.retain(|r| urls.contains(r));
    }
    for item in &mut bot.outgoing {
        if item
            .room
            .as_ref()
            .is_some_and(|room| !bot.rooms.contains(room))
        {
            item.expires = 0;
        }
        item.delivery.retain(|r, _| urls.contains(r));
    }
    if urls.is_empty() && (relays_changed || bot.running) {
        stop(bot);
        return Ok(bot.state());
    }
    if relays_changed {
        crate::relays::retire(bot, &urls);
    }
    crate::delivery::prune(bot);
    bot.save();
    if relays_changed {
        sync_jobs(bot);
    }
    crate::relays::close_retired();
    if bot.running && (rooms_changed || changed_key || relays_changed) {
        for url in bot.sockets.keys().cloned().collect::<Vec<_>>() {
            if relays_changed || changed_key {
                send(&bot.sockets[&url].id, json!(["EVENT", bot.advertisement]));
            }
            if rooms_changed {
                crate::relays::subscribe(bot, &url);
            }
            if rooms_changed && bot.rooms.is_empty() {
                send(&bot.sockets[&url].id, json!(["CLOSE", "rooms"]));
            }
        }
    }
    if !urls.is_empty()
        && (!bot.publish_to.is_empty() || !bot.banned.is_empty() || changed_key || relays_changed)
    {
        crate::profiles::start(bot);
    }
    Ok(bot.state())
}

pub fn subscription(bot: &mut Bot, v: &Value) -> Result<Value, String> {
    let key = string(v, "pubkey");
    let subscribed = v["subscribed"]
        .as_bool()
        .ok_or("Choose an existing private group.")?;
    let group = bot
        .groups
        .get_mut(key)
        .ok_or("Choose an existing private group.")?;
    if group.subscribed != subscribed {
        group.subscribed = subscribed;
        if subscribed {
            group.resumed_at = now();
        } else {
            for item in &mut bot.outgoing {
                if item.group.as_deref() == Some(key) {
                    item.expires = 0;
                }
            }
        }
        bot.save();
        crate::relays::sync_connected(bot, None);
    }
    Ok(bot.state())
}
