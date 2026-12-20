//! Spend tracking: what each response costs, from a price table per model.
//!
//! Prices come from `MODEL_PRICES` or `MODEL_PRICES_FILE` (reloaded live), one model per
//! line, in the currency of `PRICE_CURRENCY` per million tokens:
//!
//! ```text
//! # model pattern      input   output
//! gpt-4o               2.50    10.00
//! claude-sonnet-*      3       15
//! llama*               0       0
//! ```
//!
//! A pattern is a model name or a prefix ending with `*`; an exact name wins over a prefix,
//! and the longest prefix wins over shorter ones. The model is the `model` field of the
//! request. A response whose model has no price is counted as unpriced.
//!
//! Amounts are kept as integers: prices in picos (10⁻¹²) per token, spend in nanos (10⁻⁹)
//! of the currency, so sums never drift.

use std::collections::HashMap;

use crate::{backends::Pattern, usage::Usage};

/// Price of one token, in picos of the currency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Price {
    pub input: u64,
    pub output: u64,
}

impl Price {
    /// Cost of a response in nanos, rounded to the nearest nano.
    pub fn cost(&self, u: Usage) -> u64 {
        let picos =
            u.prompt as u128 * self.input as u128 + u.completion as u128 * self.output as u128;
        u64::try_from((picos + 500) / 1000).unwrap_or(u64::MAX)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriceDef {
    pub name: String,
    pub pattern: Pattern,
    pub price: Price,
}

/// The price table, ready for lookups.
#[derive(Default, Debug)]
pub struct Prices {
    exact: HashMap<String, Price>,
    /// Longest prefix first.
    prefixes: Vec<(String, Price)>,
    defs: Vec<PriceDef>,
}

impl Prices {
    pub fn new(defs: Vec<PriceDef>) -> Self {
        let mut exact = HashMap::new();
        let mut prefixes = Vec::new();
        for d in &defs {
            match &d.pattern {
                Pattern::Exact(m) => {
                    exact.insert(m.clone(), d.price);
                }
                Pattern::Prefix(p) => prefixes.push((p.clone(), d.price)),
            }
        }
        prefixes.sort_by_key(|p: &(String, Price)| std::cmp::Reverse(p.0.len()));
        Self {
            exact,
            prefixes,
            defs,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    pub fn defs(&self) -> &[PriceDef] {
        &self.defs
    }

    pub fn lookup(&self, model: &str) -> Option<Price> {
        self.exact.get(model).copied().or_else(|| {
            self.prefixes
                .iter()
                .find(|(p, _)| model.starts_with(p.as_str()))
                .map(|(_, price)| *price)
        })
    }

    /// Cost of a response in nanos. `None` when the model has no price.
    pub fn cost(&self, model: Option<&str>, u: Usage) -> Option<u64> {
        self.lookup(model?).map(|p| p.cost(u))
    }
}

/// Parses a non-negative decimal number into an integer with `scale` decimal digits:
/// `parse_decimal("2.5", 3) == Some(2500)`. Digits beyond the scale are refused rather
/// than rounded, so a price is never silently changed.
pub fn parse_decimal(s: &str, scale: u32) -> Option<u64> {
    let s = s.trim();
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if (int.is_empty() && frac.is_empty())
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let frac = frac.trim_end_matches('0');
    if frac.len() > scale as usize {
        return None;
    }
    let int: u64 = if int.is_empty() { 0 } else { int.parse().ok()? };
    let frac_v: u64 = if frac.is_empty() {
        0
    } else {
        frac.parse().ok()?
    };
    int.checked_mul(10u64.pow(scale))?
        .checked_add(frac_v * 10u64.pow(scale - frac.len() as u32))
}

/// Formats nanos as a decimal amount: `1_500_000_000` → `1.5`, `0` → `0`.
pub fn money(nanos: u64) -> String {
    let int = nanos / 1_000_000_000;
    let frac = nanos % 1_000_000_000;
    if frac == 0 {
        return int.to_string();
    }
    let f = format!("{frac:09}");
    format!("{int}.{}", f.trim_end_matches('0'))
}

/// Parses the price table: `pattern input output` per line (or separated by `;`), prices
/// per million tokens with at most 6 decimals.
pub fn parse_prices(text: &str) -> Result<Vec<PriceDef>, Vec<String>> {
    let mut defs: Vec<PriceDef> = Vec::new();
    let mut errors = Vec::new();
    for (n, line) in text.split(['\n', ';']).enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [pat, input, output] = parts[..] else {
            errors.push(format!(
                "price {}: expected `model input output` (prices per million tokens)",
                n + 1
            ));
            continue;
        };
        let pattern = match Pattern::parse(pat) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("price {}: {e}", n + 1));
                continue;
            }
        };
        // Per million tokens with 6 decimals = picos per token.
        let price = |v: &str| {
            parse_decimal(v, 6).filter(|p| *p <= 1_000_000_000_000).ok_or_else(|| {
                format!(
                    "price {} ({pat}): invalid price {v:?}, expected a number such as 2.50 (at most 6 decimals, at most 1000000)",
                    n + 1
                )
            })
        };
        let (input, output) = match (price(input), price(output)) {
            (Ok(i), Ok(o)) => (i, o),
            (i, o) => {
                errors.extend(i.err().into_iter().chain(o.err()));
                continue;
            }
        };
        if defs.iter().any(|d| d.pattern == pattern) {
            errors.push(format!("price {} ({pat}): model listed twice", n + 1));
            continue;
        }
        defs.push(PriceDef {
            name: pat.to_string(),
            pattern,
            price: Price { input, output },
        });
    }
    if errors.is_empty() {
        Ok(defs)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(prompt: u64, completion: u64) -> Usage {
        Usage { prompt, completion }
    }

    #[test]
    fn decimals() {
        assert_eq!(parse_decimal("2.5", 3), Some(2500));
        assert_eq!(parse_decimal("0.000001", 6), Some(1));
        assert_eq!(parse_decimal(".5", 2), Some(50));
        assert_eq!(parse_decimal("3", 0), Some(3));
        assert_eq!(parse_decimal("1.50000", 2), Some(150));
        for bad in ["", ".", "-1", "1e3", "0.0000001", "abc", "1.2.3"] {
            assert_eq!(parse_decimal(bad, 6), None, "{bad}");
        }
        assert_eq!(money(1_500_000_000), "1.5");
        assert_eq!(money(0), "0");
        assert_eq!(money(12_345), "0.000012345");
    }

    #[test]
    fn table_and_lookup() {
        let defs = parse_prices(
            "gpt-4o 2.50 10.00\n# local models are free\nllama* 0 0; claude-* 3 15\nclaude-haiku-* 0.8 4",
        )
        .unwrap();
        let p = Prices::new(defs);
        assert_eq!(p.defs().len(), 4);
        // 1000 prompt tokens at 2.50/M + 500 completion at 10/M = 0.0025 + 0.005
        assert_eq!(p.cost(Some("gpt-4o"), u(1000, 500)), Some(7_500_000));
        assert_eq!(p.cost(Some("gpt-4o-mini"), u(1000, 500)), None);
        assert_eq!(p.cost(Some("llama3:8b"), u(1000, 500)), Some(0));
        // The longest prefix wins.
        assert_eq!(
            p.lookup("claude-haiku-4-5"),
            Some(Price {
                input: 800_000,
                output: 4_000_000
            })
        );
        assert_eq!(p.lookup("claude-sonnet-4-5").unwrap().output, 15_000_000);
        assert_eq!(p.cost(None, u(1, 1)), None);
        // One token at the smallest price rounds to the nearest nano.
        assert_eq!(
            Price {
                input: 1,
                output: 0
            }
            .cost(u(1, 0)),
            0
        );
        assert_eq!(
            Price {
                input: 600,
                output: 0
            }
            .cost(u(1, 0)),
            1
        );
    }

    #[test]
    fn table_errors() {
        let e = parse_prices("gpt-4o 2.5\nx 1 -2\na*b 1 1\nm 1 1\nm 2 2").unwrap_err();
        assert_eq!(e.len(), 4, "{e:?}");
        assert!(parse_prices("").unwrap().is_empty());
    }
}
