//! The prices widget: symbols the user follows (stocks, currency pairs and
//! cryptocurrencies), with an optional alert (`BTC>70000`), and how each one is
//! looked up and read. No network here.

/// Where a price comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// CoinGecko, by coin id (`bitcoin`).
    Crypto(&'static str),
    /// Yahoo Finance, by symbol (`AAPL`, `EURUSD=X`, `^GSPC`).
    Yahoo(String),
}

/// `>` or `<`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Above,
    Below,
}

/// A followed symbol, as written (`btc>70000` is `BTC` with an alert).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub symbol: String,
    pub alert: Option<(Cmp, f64)>,
}

/// A price and its change over the day, in percent.
#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub symbol: String,
    pub price: f64,
    pub change_pct: Option<f64>,
}

const CRYPTO: [(&str, &str); 10] = [
    ("BTC", "bitcoin"),
    ("ETH", "ethereum"),
    ("SOL", "solana"),
    ("DOGE", "dogecoin"),
    ("XRP", "ripple"),
    ("ADA", "cardano"),
    ("BNB", "binancecoin"),
    ("LTC", "litecoin"),
    ("DOT", "polkadot"),
    ("AVAX", "avalanche-2"),
];

/// Most symbols followed at once.
pub const MAX_SYMBOLS: usize = 8;

/// Reads `AAPL`, `btc` or `BTC>70000`. Anything that could not be a symbol gives `None`.
#[must_use]
pub fn parse_entry(text: &str) -> Option<Entry> {
    let text = text.trim();
    let (symbol, alert) = match text.find(['>', '<']) {
        Some(at) => {
            let cmp = if text.as_bytes()[at] == b'>' {
                Cmp::Above
            } else {
                Cmp::Below
            };
            let level: f64 = text[at + 1..].trim().replace(',', ".").parse().ok()?;
            (&text[..at], level.is_finite().then_some((cmp, level)))
        }
        None => (text, None),
    };
    let symbol = symbol.trim().to_ascii_uppercase();
    let ok = (1..=12).contains(&symbol.len())
        && symbol
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '^' | '=' | '-'));
    ok.then_some(Entry { symbol, alert })
}

/// The entries of the setting, without repeats and no more than [`MAX_SYMBOLS`].
#[must_use]
pub fn entries(list: &[String]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for text in list {
        if let Some(entry) = parse_entry(text)
            && out.iter().all(|e| e.symbol != entry.symbol)
            && out.len() < MAX_SYMBOLS
        {
            out.push(entry);
        }
    }
    out
}

/// Which service answers for `symbol`.
#[must_use]
pub fn source_for(symbol: &str) -> Source {
    if let Some((_, id)) = CRYPTO.iter().find(|(s, _)| *s == symbol) {
        return Source::Crypto(id);
    }
    let is_pair = symbol.len() == 6 && symbol.chars().all(|c| c.is_ascii_alphabetic());
    Source::Yahoo(if is_pair {
        format!("{symbol}=X")
    } else {
        symbol.to_owned()
    })
}

/// `price` and change of one coin out of CoinGecko's `simple/price` answer.
#[must_use]
pub fn parse_coingecko(json: &str, id: &str) -> Option<(f64, Option<f64>)> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let coin = value.get(id)?;
    Some((
        coin.get("usd")?.as_f64()?,
        coin.get("usd_24h_change")
            .and_then(serde_json::Value::as_f64),
    ))
}

/// Price and change out of Yahoo's `v8/finance/chart` answer.
#[must_use]
pub fn parse_yahoo(json: &str) -> Option<(f64, Option<f64>)> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let meta = value.get("chart")?.get("result")?.get(0)?.get("meta")?;
    let price = meta.get("regularMarketPrice")?.as_f64()?;
    let change = meta
        .get("chartPreviousClose")
        .or_else(|| meta.get("previousClose"))
        .and_then(serde_json::Value::as_f64)
        .filter(|previous| *previous > 0.0)
        .map(|previous| (price - previous) / previous * 100.0);
    Some((price, change))
}

/// `67 241`, `1 234.5`, `189.30`, `0.0821`: enough digits for the size of the price.
#[must_use]
pub fn format_price(price: f64) -> String {
    if price >= 10_000.0 {
        let whole = price.round() as u64;
        let digits = whole.to_string();
        let mut out = String::new();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(' ');
            }
            out.push(ch);
        }
        out
    } else if price >= 100.0 {
        format!("{price:.1}")
    } else if price >= 1.0 {
        format!("{price:.2}")
    } else {
        format!("{price:.4}")
    }
}

/// `+2.1 %` / `-0.4 %`.
#[must_use]
pub fn format_change(change_pct: f64) -> String {
    format!("{change_pct:+.1} %")
}

/// Whether the alert of `entry` is true at `price`.
#[must_use]
pub fn alert_hit(entry: &Entry, price: f64) -> bool {
    match entry.alert {
        Some((Cmp::Above, level)) => price > level,
        Some((Cmp::Below, level)) => price < level,
        None => false,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn symbols_and_alerts_are_read() {
        assert_eq!(
            parse_entry(" btc>70000 "),
            Some(Entry {
                symbol: "BTC".into(),
                alert: Some((Cmp::Above, 70_000.0))
            })
        );
        assert_eq!(
            parse_entry("AAPL < 150,5").map(|e| e.alert),
            Some(Some((Cmp::Below, 150.5)))
        );
        assert_eq!(parse_entry("^GSPC").map(|e| e.symbol), Some("^GSPC".into()));
        for bad in ["", ">5", "BTC>abc", "a b", "THISISWAYTOOLONGSYM", "x;rm"] {
            assert_eq!(parse_entry(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_list_has_no_repeats_and_a_limit() {
        let list: Vec<String> = [
            "btc", "BTC>1", "eth", "x1", "x2", "x3", "x4", "x5", "x6", "x7",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let got = entries(&list);
        assert_eq!(got.len(), MAX_SYMBOLS);
        assert_eq!(got[0].symbol, "BTC");
        assert_eq!(got[0].alert, None, "the first one stays as written");
    }

    #[test]
    fn each_symbol_goes_to_the_right_service() {
        assert_eq!(source_for("BTC"), Source::Crypto("bitcoin"));
        assert_eq!(source_for("EURUSD"), Source::Yahoo("EURUSD=X".into()));
        assert_eq!(source_for("AAPL"), Source::Yahoo("AAPL".into()));
        assert_eq!(source_for("^GSPC"), Source::Yahoo("^GSPC".into()));
    }

    #[test]
    fn both_answers_are_read() {
        let gecko = r#"{"bitcoin":{"usd":67241.5,"usd_24h_change":2.13}}"#;
        assert_eq!(
            parse_coingecko(gecko, "bitcoin"),
            Some((67_241.5, Some(2.13)))
        );
        assert_eq!(parse_coingecko(gecko, "ethereum"), None);
        let yahoo = r#"{"chart":{"result":[{"meta":{"regularMarketPrice":110.0,"chartPreviousClose":100.0}}]}}"#;
        let (price, change) = parse_yahoo(yahoo).unwrap_or_default();
        assert!((price - 110.0).abs() < 1e-9 && change.is_some_and(|c| (c - 10.0).abs() < 1e-9));
        assert_eq!(parse_yahoo(r#"{"chart":{"result":null}}"#), None);
        assert_eq!(parse_yahoo("x"), None);
    }

    #[test]
    fn prices_and_changes_are_formatted_for_a_small_chip() {
        assert_eq!(format_price(67_241.4), "67 241");
        assert_eq!(format_price(1_234_567.0), "1 234 567");
        assert_eq!(format_price(189.3), "189.3");
        assert_eq!(format_price(12.345), "12.35");
        assert_eq!(format_price(0.0821), "0.0821");
        assert_eq!(format_change(2.13), "+2.1 %");
        assert_eq!(format_change(-0.44), "-0.4 %");
    }

    #[test]
    fn alerts_fire_past_the_level_only() {
        let up = parse_entry("BTC>70000").unwrap_or_else(|| Entry {
            symbol: String::new(),
            alert: None,
        });
        assert!(alert_hit(&up, 70_001.0) && !alert_hit(&up, 70_000.0));
        let down = parse_entry("ETH<2000").unwrap_or_else(|| Entry {
            symbol: String::new(),
            alert: None,
        });
        assert!(alert_hit(&down, 1_999.0) && !alert_hit(&down, 2_000.0));
        assert!(!alert_hit(
            &parse_entry("SOL").unwrap_or_else(|| Entry {
                symbol: String::new(),
                alert: None
            }),
            1.0
        ));
    }
}
