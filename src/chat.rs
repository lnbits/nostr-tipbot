use crate::{
    bot::{Bot, Outgoing},
    commands::{self, Command},
    events::{self, Event, GroupProfile, Tags},
    identifiers::hex,
    lnbits::extension::{nostr, utils_currencies as currencies},
    store::*,
};
use serde_json::{Value, json};
pub fn verified(e: &Event) -> bool {
    e.shape()
        && e.sig.as_ref().is_some_and(|s| hex(s, 128))
        && nostr::verify_event(&nostr::Event {
            event_json: stringify(e),
        })
        .valid
}
fn event_id(e: &Event) -> String {
    nostr::event_id(&nostr::Event {
        event_json: json!({"kind":e.kind,"pubkey":e.pubkey,"created_at":e.created_at,"tags":e.tags,"content":e.content}).to_string(),
    })
    .event_id
}
fn decrypt(secret: &str, e: &Event) -> Option<Event> {
    let result = nostr::nip44_decrypt(&nostr::DecryptInput {
        ciphertext: e.content.clone(),
        private_key: secret.into(),
        public_key: e.pubkey.clone(),
    });
    serde_json::from_str::<Event>(&result.plaintext)
        .ok()
        .filter(Event::shape)
}
fn unpack(secret: &str, outer: &Event) -> Option<Event> {
    let seal = decrypt(secret, outer)?;
    if seal.kind != 13 || !verified(&seal) {
        return None;
    }
    let mut inner = decrypt(secret, &seal)?;
    if inner.pubkey != seal.pubkey {
        return None;
    }
    match inner.kind {
        1014 => {
            if !seal.tags.is_empty() {
                if seal.tags.len() != 1 || inner.sig.is_some() {
                    return None;
                }
                inner.sig = Some(seal.single("invitation_proof")?.into());
            }
            verified(&inner).then_some(inner)
        }
        14 if inner.sig.is_none() && seal.tags.is_empty() && event_id(&inner) == inner.id => {
            Some(inner)
        }
        _ => None,
    }
}
enum Channel {
    Room(String),
    Group {
        identity: String,
        key: String,
        proof: Tags,
    },
    Direct(Vec<String>),
}
pub fn receive(bot: &mut Bot, url: &str, sub: &str, recipient: Option<String>, raw: &Value) {
    let Ok(e) = serde_json::from_value::<Event>(raw.clone()) else {
        return;
    };
    if !e.shape() || e.pubkey == bot.public || !bot.relays.iter().any(|r| r == url) {
        return;
    }
    match (sub, e.kind) {
        ("group-profiles", 0) => {
            if let Some(g) = bot.groups.get_mut(&e.pubkey)
                && g.active()
                && g.profile
                    .as_ref()
                    .is_none_or(|p| e.created_at > p.at || (e.created_at == p.at && e.id < p.id))
                && let Some(data) = crate::profiles::metadata(&e)
            {
                g.profile = Some(GroupProfile {
                    name: crate::profiles::display(&data),
                    at: e.created_at,
                    id: e.id,
                });
                bot.save();
            }
        }
        ("rooms", 9) => {
            if let Some(room) = e
                .single("a")
                .filter(|room| bot.rooms.iter().any(|r| r == room))
                && verified(&e)
            {
                reply(bot, &e, url, Channel::Room(room.into()));
            }
        }
        (_, 1059)
            if recipient.is_some()
                && e.single("p") == recipient.as_deref()
                && e.content.len() <= 24000 =>
        {
            crate::delivery::accept(bot, &e, url)
        }
        _ => {}
    }
}
pub fn gift(bot: &mut Bot, outer: &Event, url: &str) {
    let Some(target) = outer.single("p") else {
        return;
    };
    let key = if target == bot.public {
        &bot.secret
    } else {
        let Some(g) = bot.groups.values().find(|g| g.key == target && g.active()) else {
            return;
        };
        &g.secret
    };
    let Some(inner) = unpack(key, outer) else {
        return;
    };
    if inner.pubkey == bot.public
        || bot.retired.contains(&inner.pubkey)
        || bot.groups.values().any(|g| g.key == inner.pubkey)
    {
        return;
    }
    if inner.kind == 1014 {
        if target != bot.public {
            return;
        }
        let old = bot
            .groups
            .get(&inner.pubkey)
            .map(|g| (g.key.clone(), g.conflict));
        if events::accept_ticket(&mut bot.groups, &bot.public, &inner, public_key) {
            let group = &bot.groups[&inner.pubkey];
            if old.as_ref().is_some_and(|(key, _)| key != &group.key) {
                bot.retired.insert(old.as_ref().unwrap().0.clone());
            }
            if old
                .as_ref()
                .is_none_or(|(key, conflict)| *key != group.key || *conflict != group.conflict)
            {
                for o in &mut bot.outgoing {
                    if o.group.as_ref() == Some(&inner.pubkey) {
                        o.expires = 0;
                    }
                }
                crate::delivery::prune(bot);
                bot.save();
                crate::relays::sync_connected(bot, Some(url));
            } else {
                bot.save();
            }
        }
    } else if target == bot.public {
        if let Some(peers) = inner.peers(&bot.public).filter(|p| !p.is_empty()) {
            reply(bot, &inner, url, Channel::Direct(peers));
        }
    } else if let Some(identity) = inner.single("h")
        && let Some(group) = bot.groups.get(identity).filter(|g| g.key == target)
        && let Some(proof) = group.reply_tags(&inner, identity, |e| {
            let mut signed = e.clone();
            signed.id = event_id(&signed);
            verified(&signed)
        })
    {
        reply(
            bot,
            &inner,
            url,
            Channel::Group {
                identity: identity.into(),
                key: target.into(),
                proof,
            },
        );
    }
}
fn reply(bot: &mut Bot, e: &Event, url: &str, mut channel: Channel) {
    if bot.banned.contains(&e.pubkey) {
        return;
    }
    let Some(cmd) = commands::parse(&e.content, &bot.npub, &bot.public) else {
        return;
    };
    let blocked = matches!(&cmd,Command::Tip{target:commands::Target::Person(p),..} if bot.banned.contains(p));
    let clock = now();
    let cached = bot
        .outgoing
        .iter()
        .any(|o| o.command == e.id && o.expires > clock);
    if cached {
        if blocked {
            return;
        }
        let mut slots = vec![];
        for item in bot
            .outgoing
            .iter_mut()
            .filter(|o| o.command == e.id && o.expires > clock && !o.delivery.contains_key(url))
        {
            item.delivery.insert(url.into(), json!(false));
            slots.push(item.slot);
        }
        if !slots.is_empty() {
            if matches!(
                cmd,
                Command::Tip { .. } | Command::Balance | Command::Invoice(_)
            ) {
                crate::wallets::remember(bot, &e.id, url);
            }
            bot.save();
            for slot in slots {
                crate::delivery::publish(bot, url, slot);
            }
        }
        return;
    }
    if bot.seen.get(&e.id).is_some_and(|at| *at > clock)
        || e.created_at < bot.since.max(clock.saturating_sub(900))
        || e.created_at > clock + 60
    {
        return;
    }
    let shared = !matches!(&channel,Channel::Direct(peers) if peers.len()==1);
    if matches!(cmd, Command::Balance) {
        channel = Channel::Direct(vec![e.pubkey.clone()]);
    }
    crate::delivery::prune(bot);
    let needed = match &channel {
        Channel::Direct(p) => p.len(),
        _ => 1,
    };
    if bot.seen.len() >= 256
        || bot.outgoing.len() + needed > 256
        || bot
            .outgoing
            .iter()
            .filter(|o| o.expires > clock && o.delivery.values().any(|v| v == false))
            .count()
            + needed
            > 24
    {
        return;
    }
    let content = match &cmd {
        Command::Help => commands::HELP.into(),
        Command::Usage(s) => (*s).into(),
        Command::Price(cur) => {
            if !currencies::list_currencies().currencies.contains(cur) {
                format!("Unsupported currency: {cur}")
            } else {
                crate::money::price_text(
                    cur,
                    currencies::rate(&currencies::Code {
                        currency: cur.clone(),
                    })
                    .price,
                )
            }
        }
        Command::Tip {
            addressed: false, ..
        } if shared => format!(
            "Mention this bot before /tip in a group: nostr:{} /tip <recipient> 100 [memo]",
            bot.npub
        ),
        _ if blocked => "This recipient is blocked.".into(),
        _ => crate::wallets::execute(bot, e, &cmd, url),
    };
    let urls = [url.to_owned()];
    let mut slots = vec![];
    let common = Outgoing {
        command: e.id.clone(),
        ..Default::default()
    };
    match channel {
        Channel::Room(room) => {
            let post = sign(
                json!({"kind":9,"created_at":clock,"content":content,"tags":[["a",room],["q",e.id,url,e.pubkey]]}),
                &bot.secret,
            );
            slots.push(crate::delivery::enqueue(
                bot,
                &post,
                Outgoing {
                    room: Some(room),
                    ..common
                },
                &urls,
            ));
        }
        other => {
            let (group, peers, mut tags) = match other {
                Channel::Direct(peers) => {
                    let tags = peers.iter().map(|p| vec!["p".into(), p.clone()]).collect();
                    (None, peers, tags)
                }
                Channel::Group {
                    identity,
                    key,
                    proof,
                } => (Some(identity), vec![key], proof),
                Channel::Room(_) => unreachable!(),
            };
            tags.push(vec![
                "e".into(),
                e.id.clone(),
                "".into(),
                "reply".into(),
                e.pubkey.clone(),
            ]);
            let rumor = json!({"kind":14,"created_at":clock,"content":content,"tags":tags});
            for p in peers {
                let gift = wrap(rumor.clone(), &bot.secret, &p);
                slots.push(crate::delivery::enqueue(
                    bot,
                    &gift,
                    Outgoing {
                        group: group.clone(),
                        recipient: group.is_none().then_some(p),
                        ..common.clone()
                    },
                    &urls,
                ));
            }
        }
    }
    bot.seen
        .insert(e.id.clone(), (clock + 900).max(e.created_at + 901));
    bot.save();
    for slot in slots {
        crate::delivery::publish(bot, url, slot);
    }
}
