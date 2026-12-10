//! Currency conversion and display shared by wallet commands and receipts.
use crate::commands::MAX_SATS;

pub fn fiat_sats(text: &str, sats_per_unit: f64) -> Option<u64> {
    if !sats_per_unit.is_finite() || sats_per_unit <= 0.0 {
        return None;
    }
    let sats = (text.parse::<f64>().ok()? * sats_per_unit).floor();
    if !(1.0..=MAX_SATS as f64).contains(&sats) {
        return None;
    }
    Some(sats as u64)
}

pub fn price_text(currency: &str, price: f64) -> String {
    if !price.is_finite() || price <= 0.0 {
        return format!("BTC price unavailable for {currency}.");
    }
    let price = format!("{price:.2}");
    let (whole, fraction) = price.split_once('.').unwrap_or((&price, "00"));
    format!("1 BTC = {}.{fraction} {currency}", grouped_digits(whole))
}

pub fn grouped_digits(whole: &str) -> String {
    let mut result = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i != 0 && (whole.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(c);
    }
    result
}

pub fn amount_text(sats: u64, fiat: Option<(&str, &str)>) -> String {
    match fiat {
        None => format!("{sats} sats"),
        Some(("EUR", amount)) => format!("{sats} sats (€{amount})"),
        Some((currency, amount)) => format!("{sats} sats ({amount} {currency})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn amounts_are_floored_once_and_bounded() {
        assert_eq!(fiat_sats("2.50", 123.75), Some(309));
        assert_eq!(fiat_sats("0.001", 1.0), None);
        assert_eq!(fiat_sats("1", f64::INFINITY), None);
        assert_eq!(fiat_sats("9007199254741", 1.0), None);
    }
    #[test]
    fn displays_quotes_and_saved_receipt_amounts() {
        assert_eq!(price_text("USD", 92345.67), "1 BTC = 92,345.67 USD");
        assert_eq!(amount_text(309, Some(("EUR", "2.50"))), "309 sats (€2.50)");
    }
}
