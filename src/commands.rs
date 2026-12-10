use crate::identifiers::pubkey;

pub const HELP: &str = concat!(
    "/price [EUR] — bitcoin price (defaults to USD)\n",
    "/invoice 1000 [note] — receive 1,000 sats and get a paid notification\n",
    "/lnaddress — get your wallet’s Lightning address in a private DM\n",
    "/balance — get your balance in a private DM\n",
    "/history [1-100] — get your latest tips privately (default 10)\n",
    "/tip 100 [memo] — reply to a message to tip its author\n",
    "/tip <npub or Lightning address> 100 [memo] — send 100 sats\n",
    "/tip <npub or Lightning address> EUR 5.50 [memo] — send the equivalent in sats\n",
    "Tips to an npub also send the recipient a private receipt.\n",
    "/tip <BOLT11 invoice> [memo] — pay the amount on the invoice\n",
    "In a group, mention the bot before /tip to choose which bot pays.\n",
    "/help — show these commands",
);
pub const MAX_SATS: u64 = 9_007_199_254_740;
pub enum Command {
    Price(String),
    Help,
    Balance,
    LightningAddress,
    History(u32),
    Invoice(u64, String),
    Tip {
        target: Target,
        amount: Amount,
        memo: String,
        addressed: bool,
    },
    Usage(&'static str),
}
pub enum Target {
    Reply,
    Person(String),
    Address(String),
    Invoice(String),
}
pub enum Amount {
    Sats(u64),
    Fiat(String, String),
    Encoded,
}

fn currency(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|c| c.is_ascii_alphabetic())
}
fn sats(value: &str) -> Option<u64> {
    if value.starts_with('0') || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|v| (1..=MAX_SATS).contains(v))
}
fn fiat(value: &str) -> bool {
    let (whole, frac) = value
        .split_once('.')
        .map_or((value, None), |(a, b)| (a, Some(b)));
    value.len() <= 16
        && !whole.is_empty()
        && (whole == "0" || !whole.starts_with('0'))
        && whole.bytes().all(|c| c.is_ascii_digit())
        && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|c| c.is_ascii_digit()))
        && value.bytes().any(|c| matches!(c, b'1'..=b'9'))
}
fn identifier(s: &str) -> &str {
    s.strip_prefix('@')
        .or_else(|| {
            s.get(..6)
                .filter(|p| p.eq_ignore_ascii_case("nostr:"))
                .map(|_| &s[6..])
        })
        .unwrap_or(s)
}
fn lightning_address(s: &str) -> bool {
    let Some((user, host)) = s.split_once('@') else {
        return false;
    };
    s.len() <= 254
        && !user.is_empty()
        && user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._%+-".contains(&c))
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}
pub fn parse(input: &str, npub: &str, public: &str) -> Option<Command> {
    const USAGE: &str = "Usage: /tip <npub or Lightning address> 100 [memo], /tip <npub or Lightning address> EUR 5.50 [memo], or /tip <BOLT11 invoice> [memo] (up to 512 characters).";
    if input.len() > 9500 {
        return None;
    }
    let words: Vec<&str> = input.split_whitespace().collect();
    let is_self = |s: &str| {
        let s = identifier(s);
        s.eq_ignore_ascii_case(npub) || pubkey(s).as_deref() == Some(public)
    };
    let mut args = &words[..];
    let first = *args.first()?;
    let addressed = is_self(first);
    if addressed || first.eq_ignore_ascii_case("@nostrtipbot") {
        args = &args[1..];
    }
    let (verb, tail) = args.split_first()?;
    args = tail;
    let verb = verb.to_ascii_lowercase();
    if verb != "/tip" && args.last().is_some_and(|s| is_self(s)) {
        args = &args[..args.len() - 1];
    }
    match verb.as_str() {
        "/help" if args.is_empty() => Some(Command::Help),
        "/lnaddress" if args.is_empty() => Some(Command::LightningAddress),
        "/balance" if args.is_empty() => Some(Command::Balance),
        "/price" => {
            if input.len() > 2048 {
                return None;
            }
            let mut codes = Vec::new();
            for word in args {
                if is_self(word) || word.eq_ignore_ascii_case("@nostrtipbot") {
                    continue;
                }
                let lower = word.to_ascii_lowercase();
                if ["@", "nostr:", "npub1", "nprofile1"]
                    .iter()
                    .any(|prefix| lower.starts_with(prefix))
                {
                    return None;
                }
                codes.push(*word);
            }
            Some(match codes.as_slice() {
                [] => Command::Price("USD".into()),
                [code] if currency(code) => Command::Price(code.to_ascii_uppercase()),
                _ => Command::Usage("Usage: /price or /price EUR"),
            })
        }
        "/history" => Some(match args {
            [] => Command::History(10),
            [count] if sats(count).is_some_and(|n| n <= 100) => {
                Command::History(sats(count)? as u32)
            }
            _ => Command::Usage("Usage: /history or /history 1–100"),
        }),
        "/invoice" => Some(match args {
            [n, words @ ..] if sats(n).is_some() => {
                let note = words.join(" ");
                if note.chars().count() > 512 {
                    Command::Usage("Invoice notes can contain up to 512 characters.")
                } else {
                    Command::Invoice(sats(n)?, note)
                }
            }
            _ => Command::Usage("Usage: /invoice 1000 [note]"),
        }),
        "/tip" => {
            let Some((dest, tail)) = args.split_first() else {
                return Some(Command::Usage(USAGE));
            };
            let tag = dest.to_ascii_lowercase();
            let target = if sats(dest).is_some() || currency(dest) {
                Target::Reply
            } else if let Some(key) = pubkey(identifier(dest)) {
                Target::Person(key)
            } else if lightning_address(dest) {
                Target::Address((*dest).into())
            } else if dest.len() <= 8192
                && tag.bytes().all(|c| c.is_ascii_alphanumeric())
                && ["lnbc", "lntb"].iter().any(|p| tag.starts_with(p))
            {
                Target::Invoice((*dest).into())
            } else {
                return Some(Command::Usage(USAGE));
            };
            if !matches!(target, Target::Reply) {
                args = tail;
            }
            let amount = if matches!(target, Target::Invoice(_)) {
                Amount::Encoded
            } else if let [cur, n, tail @ ..] = args
                && currency(cur)
                && fiat(n)
            {
                args = tail;
                Amount::Fiat(cur.to_ascii_uppercase(), (*n).into())
            } else if let [n, tail @ ..] = args
                && let Some(n) = sats(n)
            {
                args = tail;
                Amount::Sats(n)
            } else {
                return Some(Command::Usage(USAGE));
            };
            let memo = args.join(" ");
            Some(if memo.chars().count() > 512 {
                Command::Usage(USAGE)
            } else {
                Command::Tip {
                    target,
                    amount,
                    memo,
                    addressed,
                }
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_limits_and_invoice_notes() {
        for (command, limit) in [("/history", 10), ("/history 1", 1), ("/history 100", 100)] {
            assert!(
                matches!(parse(command, "npub", "key"), Some(Command::History(n)) if n == limit)
            );
        }
        for args in ["0", "-1", "101", "1.5", "2 3", "+5"] {
            assert!(matches!(
                parse(&format!("/history {args}"), "npub", "key"),
                Some(Command::Usage(_))
            ));
        }
        assert!(
            matches!(parse("/invoice 5", "npub", "key"), Some(Command::Invoice(5, note)) if note.is_empty())
        );
        for (size, valid) in [(512, true), (513, false)] {
            let cmd = parse(&format!("/invoice 5 {}", "é".repeat(size)), "npub", "key");
            assert_eq!(matches!(cmd, Some(Command::Invoice(5, _))), valid);
        }
    }

    #[test]
    fn addressed_price_only_answers_for_this_bot() {
        for text in [
            "/price",
            "/PRICE usd",
            "nostr:npub1example /price USD",
            "/price @npub1example",
        ] {
            assert!(
                matches!(parse(text,"npub1example",""),Some(Command::Price(cur)) if cur=="USD")
            );
        }
        for text in [
            "@OtherBot /price",
            "/price EUR nostr:npub1other",
            "the /price",
            "/pricey",
        ] {
            assert!(parse(text, "npub1example", "").is_none());
        }
    }
    #[test]
    fn fiat_tips_require_positive_decimal_text() {
        for amount in ["0", "-3", "1e4", "2,50", "1.2.3", "NaN", "01.50"] {
            assert!(matches!(
                parse(
                    &format!("/tip coffee@example.com EUR {amount}"),
                    "npub",
                    "key"
                ),
                Some(Command::Usage(_))
            ));
        }
        assert!(
            matches!(parse("/tip coffee@example.com EUR 5.50 two coffees","npub","key"),Some(Command::Tip{amount:Amount::Fiat(c,value),memo,..}) if c=="EUR" && value=="5.50" && memo=="two coffees")
        );
    }
}
