use crate::{backoff::Retry, events::Membership, lnbits::extension::nostr, store::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub about: String,
    pub picture: String,
}
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Lookup {
    pub id: String,
    pub authors: Vec<String>,
    pub relays: Vec<String>,
    pub until: u64,
}
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Socket {
    pub id: String,
    pub reader: Option<Reader>,
    pub lookup: Option<String>,
    pub resubscribe: bool,
}
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Reader {
    pub key: String,
    pub id: String,
    pub challenge: String,
    pub proof: String,
    pub authenticated: bool,
}
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct RelayRetry {
    pub primary: Retry,
    pub group: Retry,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Bot {
    pub id: String,
    #[serde(rename = "pub")]
    pub public: String,
    pub npub: String,
    pub secret: String,
    pub running: bool,
    pub since: u64,
    pub relays: Vec<String>,
    pub rooms: Vec<String>,
    pub banned: BTreeSet<String>,
    pub retired: BTreeSet<String>,
    pub profile: Profile,
    pub profile_event: Value,
    pub publish_to: Vec<String>,
    pub advertisement: Value,
    pub lookup: Option<Lookup>,
    pub lookup_seq: u64,
    pub meta_cursor: usize,
    pub profile_job: bool,
    pub jobs_dirty: bool,
    pub generation: u64,
    pub outgoing: Vec<Outgoing>,
    pub seen: BTreeMap<String, u64>,
    pub retry_cursor: usize,
    pub retry_incoming: bool,
    pub payment_cursor: usize,
    #[serde(skip)]
    pub groups: BTreeMap<String, Membership>,
    #[serde(skip)]
    pub sockets: BTreeMap<String, Socket>,
    #[serde(skip)]
    original: [String; 3],
}
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Outgoing {
    pub slot: usize,
    pub id: String,
    pub command: String,
    pub expires: u64,
    pub delivery: BTreeMap<String, Value>,
    pub retries: BTreeMap<String, (u32, u64)>,
    pub room: Option<String>,
    pub group: Option<String>,
    pub recipient: Option<String>,
    pub receipt: Option<String>,
}

impl Bot {
    pub fn load(create: bool) -> Option<Self> {
        if let Some(row) = page("bots", json!({}), "id", 1, 0, "").0.first() {
            let mut bot: Self = decode(string(row, "value_json"));
            bot.groups = decode(string(row, "groups_json"));
            bot.sockets = decode(string(row, "sockets_json"));
            bot.original =
                ["value_json", "groups_json", "sockets_json"].map(|k| string(row, k).into());
            return Some(bot);
        }
        if !create {
            return None;
        }
        let keys = nostr::generate_keypair();
        let mut bot = Self {
            id: keys.public_key.clone(),
            npub: encode("npub", &keys.public_key),
            public: keys.public_key,
            secret: keys.private_key,
            relays: vec!["wss://relay.nostr.com".into()],
            ..Self::default()
        };
        bot.advertise();
        bot.save();
        Some(bot)
    }
    pub fn save(&mut self) {
        let bodies = [
            stringify(self),
            stringify(&self.groups),
            stringify(&self.sockets),
        ];
        if bodies == self.original {
            return;
        }
        let mut row = json!({"id":self.id,"value_json":bodies[0]});
        for (i, key) in ["value_json", "groups_json", "sockets_json"]
            .iter()
            .enumerate()
        {
            if bodies[i] != self.original[i] {
                row[key] = json!(bodies[i]);
            }
        }
        put("bots", row);
        self.original = bodies;
    }
    pub fn advertise(&mut self) {
        let time = now().max(self.advertisement["created_at"].as_u64().unwrap_or(0) + 1);
        let tags: Vec<_> = self.relays.iter().map(|r| json!(["relay", r])).collect();
        self.advertisement = sign(
            json!({"kind":10050,"created_at":time,"tags":tags,"content":""}),
            &self.secret,
        );
    }
    pub fn state(&self) -> Value {
        let mut times = BTreeMap::new();
        let mut connected = vec![];
        for url in &self.relays {
            let retry = self.retry(url);
            if let Some(at) = [retry.primary.at, retry.group.at]
                .into_iter()
                .filter(|v| *v > 0)
                .min()
            {
                times.insert(url, at);
            }
            if self.sockets.contains_key(url) && retry.primary.at == 0 {
                connected.push(url);
            }
        }
        let groups:Vec<_>=self.groups.iter().map(|(k,g)|json!({"pubkey":k,"epoch":g.epoch.to_string(),"name":g.profile.as_ref().map(|p|&p.name),"conflict":g.conflict,"subscribed":g.subscribed})).collect();
        json!({"npub":self.npub,"profile":self.profile,"profilePending":self.publish_to.len(),"running":self.running,"relayLimit":16,"relays":self.relays,"rooms":self.rooms,"banned":self.banned.iter().map(|k|encode("npub",k)).collect::<Vec<_>>(),"connected":connected,"nextRetry":times,"groups":groups})
    }
    pub fn retry(&self, url: &str) -> RelayRetry {
        record("relay_sessions", &format!("retry:{url}")).unwrap_or_default()
    }
    pub fn save_retry(&self, url: &str, v: &RelayRetry) {
        let id = format!("retry:{url}");
        if v.primary == Retry::default() && v.group == Retry::default() {
            delete("relay_sessions", &id);
        } else {
            save_record("relay_sessions", &id, v);
        }
    }
}
