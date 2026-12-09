use crate::identifiers::{hex, valid_secret};
use std::collections::{BTreeMap, BTreeSet};

pub type Tags = Vec<Vec<String>>;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Event {
    pub id: String,
    pub pubkey: String,
    pub created_at: u64,
    pub kind: u32,
    pub tags: Tags,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

impl Event {
    pub fn shape(&self) -> bool {
        self.created_at <= 9_007_199_254_740_991
            && hex(&self.id, 64)
            && hex(&self.pubkey, 64)
            && self.tags.len() <= 128
            && self.tags.iter().all(|tag| !tag.is_empty())
    }
    pub fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Option<&'a str>> {
        self.tags
            .iter()
            .filter(move |tag| tag.first().is_some_and(|s| s == key))
            .map(|tag| tag.get(1).map(String::as_str))
    }
    pub fn single<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        let mut iter = self.values(key);
        let first = iter.next()??;
        if iter.next().is_some() {
            None
        } else {
            Some(first)
        }
    }
    pub fn peers(&self, bot: &str) -> Option<Vec<String>> {
        if self.tags.iter().any(|tag| {
            tag.first().is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "h" | "epoch" | "invited_at" | "invitation_proof"
                )
            })
        }) {
            return None;
        }
        let targets = self.values("p").collect::<Option<Vec<_>>>()?;
        if targets.len() > 8 || !targets.contains(&bot) || targets.iter().any(|s| !hex(s, 64)) {
            return None;
        }
        let mut seen = BTreeSet::new();
        Some(
            std::iter::once(self.pubkey.as_str())
                .chain(targets)
                .filter(|s| *s != bot && seen.insert(*s))
                .map(str::to_owned)
                .collect(),
        )
    }
}

pub fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    s.parse::<u64>()
        .ok()
        .filter(|n| *n <= 9_007_199_254_740_991)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Membership {
    pub epoch: u64,
    pub secret: String,
    pub key: String,
    pub id: String,
    pub at: u64,
    pub proof: String,
    pub subscribed: bool,
    pub conflict: bool,
    pub resumed_at: u64,
    pub profile: Option<GroupProfile>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GroupProfile {
    pub name: String,
    pub at: u64,
    pub id: String,
}

impl Membership {
    pub fn active(&self) -> bool {
        self.subscribed && !self.conflict
    }
    pub fn reply_tags(
        &self,
        rumor: &Event,
        group: &str,
        verify_proof: impl FnOnce(&Event) -> bool,
    ) -> Option<Tags> {
        if !self.active()
            || rumor.created_at < self.resumed_at
            || rumor.pubkey == group
            || rumor.single("h") != Some(group)
            || rumor.single("p") != Some(&self.key)
            || decimal(rumor.single("epoch")?) != Some(self.epoch)
        {
            return None;
        }
        let at = decimal(rumor.single("invited_at")?)?;
        let proof = rumor.single("invitation_proof")?;
        if !hex(proof, 128) {
            return None;
        }
        let ticket = Event {
            id: String::new(),
            pubkey: group.into(),
            created_at: at,
            kind: 1014,
            tags: vec![
                vec!["p".into(), rumor.pubkey.clone()],
                vec!["epoch".into(), self.epoch.to_string()],
            ],
            content: self.secret.clone(),
            sig: Some(proof.into()),
        };
        if !verify_proof(&ticket) {
            return None;
        }
        Some(vec![
            vec!["p".into(), self.key.clone()],
            vec!["h".into(), group.into()],
            vec!["epoch".into(), self.epoch.to_string()],
            vec!["invited_at".into(), self.at.to_string()],
            vec!["invitation_proof".into(), self.proof.clone()],
        ])
    }
}

/// The caller verifies the signed ticket before invoking this function.
pub fn accept_ticket(
    groups: &mut BTreeMap<String, Membership>,
    bot: &str,
    ticket: &Event,
    public_key: impl FnOnce(&str) -> String,
) -> bool {
    if ticket.kind != 1014
        || ticket.single("p") != Some(bot)
        || ticket.tags.len() != 2
        || !valid_secret(&ticket.content)
        || ticket.pubkey == bot
    {
        return false;
    }
    let Some(epoch) = ticket.single("epoch").and_then(decimal) else {
        return false;
    };
    let Some(proof) = ticket.sig.as_ref().filter(|s| hex(s, 128)) else {
        return false;
    };
    if !groups.contains_key(&ticket.pubkey) && groups.len() >= 32 {
        return false;
    }
    if let Some(previous) = groups.get_mut(&ticket.pubkey) {
        if epoch < previous.epoch || (epoch == previous.epoch && previous.conflict) {
            return false;
        }
        if epoch == previous.epoch {
            if previous.secret != ticket.content {
                previous.conflict = true;
                return true;
            }
            if previous.at > ticket.created_at
                || (previous.at == ticket.created_at && previous.id <= ticket.id)
            {
                return false;
            }
        }
    }
    let key = public_key(&ticket.content);
    if key == bot || key == ticket.pubkey {
        return false;
    }
    let previous = groups.get(&ticket.pubkey);
    let member = Membership {
        epoch,
        secret: ticket.content.clone(),
        key,
        id: ticket.id.clone(),
        at: ticket.created_at,
        proof: proof.clone(),
        subscribed: previous.is_none_or(|m| m.subscribed),
        conflict: false,
        resumed_at: previous.map_or(0, |m| m.resumed_at),
        profile: previous.and_then(|m| m.profile.clone()),
    };
    groups.insert(ticket.pubkey.clone(), member);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ticket(epoch: &str, secret: &str) -> Event {
        Event {
            id: "1".repeat(64),
            pubkey: "2".repeat(64),
            created_at: 100,
            kind: 1014,
            tags: vec![
                vec!["p".into(), "a".repeat(64)],
                vec!["epoch".into(), epoch.into()],
            ],
            content: secret.repeat(64),
            sig: Some("e".repeat(128)),
        }
    }
    #[test]
    fn conflicts_pause_a_group_until_a_new_epoch() {
        let mut groups = BTreeMap::new();
        let bot = "a".repeat(64);
        let accept = |g: &mut BTreeMap<_, _>, e: Event| accept_ticket(g, &bot, &e, |s| s.into());
        assert!(accept(&mut groups, ticket("0", "3")));
        assert!(accept(&mut groups, ticket("0", "4")));
        assert!(!groups[&"2".repeat(64)].active());
        assert!(!accept(&mut groups, ticket("0", "3")));
        assert!(accept(&mut groups, ticket("1", "4")));
        assert!(groups[&"2".repeat(64)].active());
    }
    #[test]
    fn personal_messages_cannot_carry_group_proof() {
        let mut e = ticket("0", "3");
        e.kind = 14;
        assert!(e.peers(&"a".repeat(64)).is_none());
        e.tags.pop();
        assert_eq!(e.peers(&"a".repeat(64)), Some(vec!["2".repeat(64)]));
    }
}
