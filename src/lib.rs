mod backoff;
mod bot;
mod chat;
mod commands;
mod delivery;
mod events;
mod identifiers;
mod money;
mod profiles;
mod relays;
mod settings;
mod store;
mod wallets;

use bot::Bot;
use serde_json::{Value, json};
wit_bindgen::generate!({path:"wasm/nostrtipbot.wit",world:"nostrtipbot"});

struct Tipbot;
type Reply = Result<Value, String>;

fn respond(result: Reply) -> String {
    match result {
        Ok(data) => json!({"ok":true,"data":data}),
        Err(error) => json!({"ok":false,"error":error}),
    }
    .to_string()
}
fn request(input: &str, handler: impl FnOnce(&mut Bot, &Value) -> Reply) -> String {
    let Ok(v) = serde_json::from_str::<Value>(input) else {
        return respond(Err("Invalid JSON request.".into()));
    };
    if !v.is_object() {
        return respond(Err("Expected a JSON object.".into()));
    }
    let mut bot = Bot::load(true).expect("Bot creation returned no record");
    respond(handler(&mut bot, &v))
}
fn event(input: &str, handler: impl FnOnce(&mut Bot, &Value)) -> String {
    if let Some(mut bot) = Bot::load(false)
        && let Ok(v) = serde_json::from_str(input)
    {
        handler(&mut bot, &v);
    }
    respond(Ok(json!({})))
}
impl Guest for Tipbot {
    fn get_state(input: String) -> String {
        request(&input, |b, _| {
            relays::close_retired();
            if b.jobs_dirty {
                settings::sync_jobs(b);
            }
            if !b.running
                && b.profile_job
                && b.publish_to.is_empty()
                && b.lookup.is_none()
                && b.sockets.is_empty()
            {
                settings::profile_job(b, false);
            }
            Ok(b.state())
        })
    }
    fn get_users(input: String) -> String {
        request(&input, |b, v| profiles::users(b, v))
    }
    fn block_user(input: String) -> String {
        request(&input, profiles::block)
    }
    fn save_settings(input: String) -> String {
        request(&input, settings::settings)
    }
    fn set_running(input: String) -> String {
        request(&input, settings::running)
    }
    fn set_group_subscription(input: String) -> String {
        request(&input, settings::subscription)
    }
    fn export_bot_key(_: String) -> String {
        respond(
            Bot::load(false)
                .map(|b| json!({"nsec":store::encode("nsec",&b.secret)}))
                .ok_or_else(|| "Open Bot identity to create your bot first.".into()),
        )
    }
    fn maintain(input: String) -> String {
        relays::debug("load bot".into());
        event(&input, |b, v| {
            if b.running
                && let Some(url) = v["data"]["relay"]
                    .as_str()
                    .filter(|url| b.relays.iter().any(|r| r == url))
            {
                relays::debug("close retired sockets".into());
                relays::close_retired();
                relays::connect(b, url, v["scheduledAt"].as_u64());
            }
        })
    }
    fn retry_messages(input: String) -> String {
        event(&input, |b, _| {
            if b.running {
                delivery::retry(b)
            }
        })
    }
    fn check_payments(input: String) -> String {
        event(&input, |b, _| {
            if b.running {
                wallets::maintain(b);
                wallets::import_history(b);
            }
        })
    }
    fn maintain_profiles(input: String) -> String {
        event(&input, |b, _| profiles::maintain(b))
    }
    fn invoice_paid(input: String) -> String {
        event(&input, |b, v| wallets::paid(b, v))
    }
    fn relay_event(input: String) -> String {
        event(&input, relays::frame)
    }
}
export!(Tipbot);
