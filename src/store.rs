use crate::lnbits::extension::{host, nostr};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub fn get(table: &str, id: &str) -> Option<Value> {
    host::storage_get(&host::ReadRequest {
        table: table.into(),
        id: id.into(),
    })
    .data_json
    .map(|data| decode(&data))
}
pub fn put(table: &str, row: Value) {
    host::storage_set(&host::WriteRequest {
        table: table.into(),
        data_json: row.to_string(),
    });
}
pub fn delete(table: &str, id: &str) {
    host::storage_delete(&host::ReadRequest {
        table: table.into(),
        id: id.into(),
    });
}
pub fn page(
    table: &str,
    filters: Value,
    sort_by: &str,
    limit: u32,
    offset: u32,
    search: &str,
) -> (Vec<Value>, u64) {
    let result = host::storage_get_paginated(&host::PageRequest {
        table: table.into(),
        filters_json: filters.to_string(),
        search: search.into(),
        search_fields: if search.is_empty() {
            vec![]
        } else {
            vec!["name".into(), "npub".into()]
        },
        sort_by: sort_by.into(),
        descending: false,
        limit,
        offset,
    });
    (decode(&result.rows_json), result.total)
}
// Malformed stored records must stop an invocation, especially a payment retry.
pub fn decode<T: DeserializeOwned>(data: &str) -> T {
    serde_json::from_str(data).expect("Invalid stored record")
}
pub fn stringify(data: &impl Serialize) -> String {
    serde_json::to_string(data).expect("Cannot encode record")
}
pub fn record<T: DeserializeOwned>(table: &str, id: &str) -> Option<T> {
    get(table, id).map(|row| decode(row["value_json"].as_str().expect("Missing record body")))
}
pub fn save_record(table: &str, id: &str, body: &impl Serialize) {
    put(table, json!({"id":id,"value_json":stringify(body)}));
}
pub fn now() -> u64 {
    host::now().timestamp
}
pub fn encode(prefix: &str, key: &str) -> String {
    nostr::encode_nip19(&nostr::Parts {
        prefix: prefix.into(),
        value: key.into(),
        relays: None,
        author: None,
        kind: None,
    })
    .encoded
}
pub fn public_key(secret: &str) -> String {
    nostr::get_public_key(&nostr::Secret {
        private_key: secret.into(),
    })
    .public_key
}
pub fn sign(body: Value, secret: &str) -> Value {
    decode(
        &nostr::sign_event(&nostr::SignedInput {
            event_json: body.to_string(),
            private_key: secret.into(),
        })
        .event_json,
    )
}
pub fn wrap(body: Value, secret: &str, recipient: &str) -> Value {
    decode(
        &nostr::gift_wrap(&nostr::GiftInput {
            event_json: body.to_string(),
            private_key: secret.into(),
            recipient: recipient.into(),
        })
        .event_json,
    )
}
pub fn send(id: &str, frame: Value) {
    host::websocket_send(&host::SendRequest {
        connection_id: id.into(),
        text: frame.to_string(),
    });
}
pub fn string<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
