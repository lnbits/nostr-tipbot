const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const CURVE_ORDER: &str = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141";

pub fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn valid_secret(value: &str) -> bool {
    hex(value, 64) && value < CURVE_ORDER && value.bytes().any(|c| c != b'0')
}

pub fn relay_url(value: &str) -> Option<String> {
    if value.len() > 128 {
        return None;
    }
    let (scheme, rest) = value.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("wss")
        || rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\'))
    {
        return None;
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => {
            if port.len() > 5 || !port.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let port = port.parse::<u16>().ok().filter(|n| *n != 0)?;
            (
                host,
                if port == 443 {
                    String::new()
                } else {
                    format!(":{port}")
                },
            )
        }
        None => (authority, String::new()),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return None;
    }
    let mut url = format!("wss://{}{port}", host.to_ascii_lowercase());
    if !path.is_empty() {
        url.push('/');
        url.push_str(path);
    }
    Some(url)
}

pub fn room_address(room: &str) -> bool {
    let Some((owner, name)) = room.strip_prefix("34550:").and_then(|s| s.split_once(':')) else {
        return false;
    };
    hex(owner, 64)
        && !name.is_empty()
        && name.chars().count() <= 128
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn checksum_step(state: u32, word: u8) -> u32 {
    let generators = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let top = state >> 25;
    let mut next = ((state & 0x1ffffff) << 5) ^ u32::from(word);
    for (i, g) in generators.into_iter().enumerate() {
        if (top >> i) & 1 != 0 {
            next ^= g;
        }
    }
    next
}

// Relay hints in an nprofile are metadata, never destinations for bot traffic.
fn decode(token: &str) -> Option<(String, Vec<u8>)> {
    if !token.is_ascii()
        || token.len() > 1024
        || (token != token.to_ascii_lowercase() && token != token.to_ascii_uppercase())
    {
        return None;
    }
    let token = token.to_ascii_lowercase();
    let (hrp, encoded) = token.rsplit_once('1')?;
    if encoded.len() < 6 || !matches!(hrp, "npub" | "nprofile" | "nsec") {
        return None;
    }
    let mut checksum = 1;
    for c in hrp
        .bytes()
        .map(|c| c >> 5)
        .chain([0])
        .chain(hrp.bytes().map(|c| c & 31))
    {
        checksum = checksum_step(checksum, c);
    }
    let mut bytes = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for (i, c) in encoded.bytes().enumerate() {
        let w = CHARSET.iter().position(|v| *v == c)? as u8;
        checksum = checksum_step(checksum, w);
        if i < encoded.len() - 6 {
            buffer = (buffer << 5) | u32::from(w);
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                bytes.push((buffer >> bits) as u8);
            }
        }
    }
    if checksum != 1 || bits >= 5 || buffer & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some((hrp.to_owned(), bytes))
}

fn key_hex(bytes: &[u8]) -> Option<String> {
    use std::fmt::Write;
    if bytes.len() != 32 {
        return None;
    }
    let mut key = String::with_capacity(64);
    for byte in bytes {
        write!(key, "{byte:02x}").ok()?;
    }
    Some(key)
}

pub fn pubkey(value: &str) -> Option<String> {
    let (hrp, data) = decode(value)?;
    if hrp == "npub" {
        return key_hex(&data);
    }
    if hrp != "nprofile" {
        return None;
    }
    let mut rest = &data[..];
    let mut found = None;
    while !rest.is_empty() {
        let (&kind, tail) = rest.split_first()?;
        let (&length, tail) = tail.split_first()?;
        let (value, more) = tail.split_at_checked(length as usize)?;
        if kind == 0 {
            if found.is_some() {
                return None;
            }
            found = Some(key_hex(value)?);
        }
        rest = more;
    }
    found
}

pub fn secret(value: &str) -> Option<String> {
    let (hrp, data) = decode(value)?;
    if hrp != "nsec" {
        return None;
    }
    key_hex(&data).filter(|key| valid_secret(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relay_settings_and_dm_tags_use_one_canonical_url() {
        assert_eq!(
            relay_url("wss://Relay.Example:443/").as_deref(),
            Some("wss://relay.example")
        );
        assert_eq!(
            relay_url("wss://a.example:9443/one").as_deref(),
            Some("wss://a.example:9443/one")
        );
        for bad in [
            "ws://relay.test",
            "wss://user@relay.test",
            "wss://relay.test/#x",
            "wss://relay.test/?token=1",
            "wss://relay.test:98765",
            "wss://relay.test:0",
        ] {
            assert!(relay_url(bad).is_none());
        }
    }
    #[test]
    fn nip19_checksum_and_profile_tlv_are_verified() {
        let id = "nprofile1qqs8n0nx0muaewav2ksx99wwsu9swq5mlndjmn3gm9vl9q2mzmup0xqpzdmhxue69uhhyetvv9ujuetcv9khqmr99mvt54";
        assert_eq!(
            pubkey(id).as_deref(),
            Some("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
        );
        assert_eq!(pubkey(&id[..id.len() - 2]), None);
        assert!(secret(id).is_none());
    }
}
