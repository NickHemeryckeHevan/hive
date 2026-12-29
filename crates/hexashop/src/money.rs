//! Money is counted in cents, so nothing gets lost in rounding.

use hive_core::{HttpError, abort};

/// More than this is a typing mistake: a hundred million.
const MOST: f64 = 100_000_000.0;

/// What someone typed in the panel: 12.5 is 1250 cents.
pub(crate) fn cents(amount: f64, what: &str) -> Result<i64, HttpError> {
    if !(0.0..=MOST).contains(&amount) {
        return Err(abort(400, format!("{what}: this is not an amount.")));
    }
    let cents = (amount * 100.0).round();
    if (amount * 100.0 - cents).abs() > 1e-6 * amount.max(1.0) {
        return Err(abort(400, format!("{what}: use at most two decimals.")));
    }
    Ok(cents as i64)
}

pub(crate) fn amount(cents: i64) -> f64 {
    cents as f64 / 100.0
}

/// `12.50`, as payment services want it.
pub(crate) fn plain(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}{}.{:02}", cents / 100, cents % 100)
}

/// The part of `whole` that fits `part` of `all`, rounded down.
fn share(whole: i64, part: i64, all: i64) -> i64 {
    match all {
        0 => 0,
        _ => (i128::from(whole) * i128::from(part) / i128::from(all)) as i64,
    }
}

/// How much VAT is in an amount that includes it. The rate is in hundredths of a percent.
pub(crate) fn vat_in(amount: i64, rate: i64) -> i64 {
    let (amount, rate) = (i128::from(amount), i128::from(rate));
    let whole = 10_000 + rate;
    // Rounded to the nearest cent.
    ((2 * amount * rate + whole) / (2 * whole)) as i64
}

/// Take a discount off amounts per VAT rate, in proportion, to the cent.
pub(crate) fn take_off(discount: i64, amounts: &mut [(i64, i64)]) {
    let all: i64 = amounts.iter().map(|(_, amount)| amount).sum();
    let mut left = discount.min(all);
    let whole = left;
    let parts: Vec<i64> = amounts
        .iter()
        .map(|(_, amount)| share(whole, *amount, all))
        .collect();
    for ((_, amount), part) in amounts.iter_mut().zip(parts) {
        *amount -= part;
        left -= part;
    }
    // At most one cent for each rate is left.
    for (_, amount) in amounts.iter_mut() {
        if left > 0 && *amount > 0 {
            *amount -= 1;
            left -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts() {
        assert_eq!(cents(12.5, "Price").unwrap(), 1250);
        assert_eq!(cents(0.29, "Price").unwrap(), 29);
        assert_eq!(cents(1.005, "Price").unwrap_err().status, 400);
        assert_eq!(cents(1_234_567.89, "Price").unwrap(), 123_456_789);
        for odd in [-1.0, f64::NAN, f64::INFINITY, 1e12] {
            assert!(cents(odd, "Price").is_err(), "{odd}");
        }
        assert_eq!(plain(5), "0.05");
        assert_eq!(plain(-1250), "-12.50");
    }

    #[test]
    fn vat_is_inside_the_price() {
        assert_eq!(vat_in(12_100, 2100), 2100);
        assert_eq!(vat_in(1060, 600), 60);
        assert_eq!(vat_in(350, 600), 20);
        assert_eq!(vat_in(350, 0), 0);
    }

    #[test]
    fn a_discount_is_spread_to_the_cent() {
        let mut amounts = [(600, 1000), (2100, 1000), (0, 1000)];
        take_off(100, &mut amounts);
        assert_eq!(amounts, [(600, 966), (2100, 967), (0, 967)]);
        take_off(99_999, &mut amounts);
        assert_eq!(amounts, [(600, 0), (2100, 0), (0, 0)]);
        take_off(5, &mut []);
    }
}
