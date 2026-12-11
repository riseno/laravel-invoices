use laravel_currency::{Money, Rounding};

use super::{Priced, TaxRounding, ToPrice, price};
use crate::{Error, Line, Tax};

fn eur(amount: &str) -> Money {
    Money::of(amount, "EUR").unwrap()
}

fn line(amount: &str, taxes: &[Tax]) -> ToPrice {
    ToPrice {
        description: "line".into(),
        amount: eur(amount),
        taxes: taxes.to_vec(),
        given: None,
    }
}

fn priced(lines: &[ToPrice], method: TaxRounding) -> Priced {
    price(lines, eur("0").currency, method, Rounding::HalfUp).unwrap()
}

/// The amounts as text, to compare in one assertion.
fn text(amounts: impl IntoIterator<Item = Money>) -> Vec<String> {
    amounts
        .into_iter()
        .map(|amount| amount.to_string())
        .collect()
}

/// Every line adds up to the invoice, and every rate's total to its lines' shares.
fn adds_up(priced: &Priced) {
    let sum = |amounts: Vec<Money>| Money::sum(amounts).unwrap();
    assert_eq!(
        sum(priced.lines.iter().map(|line| line.net).collect()),
        priced.subtotal
    );
    assert_eq!(
        sum(priced.lines.iter().map(|line| line.tax).collect()),
        priced.tax
    );
    assert_eq!(
        sum(priced.lines.iter().map(|line| line.total).collect()),
        priced.total
    );
    assert_eq!(priced.subtotal.add(priced.tax).unwrap(), priced.total);
    if !priced.taxes.is_empty() {
        assert_eq!(
            sum(priced.taxes.iter().map(|tax| tax.amount).collect()),
            priced.tax
        );
    }
    for line in &priced.lines {
        let zero = Money {
            amount: 0,
            ..line.net
        };
        let taxes = line.taxes.iter().map(|tax| tax.amount);
        assert_eq!(taxes.fold(zero, |sum, tax| sum.add(tax).unwrap()), line.tax);
    }
}

#[test]
fn a_rate_is_rounded_once_on_the_invoice_or_on_each_line() {
    let vat = [Tax::new("VAT", "20")];
    let lines = [line("0.33", &vat), line("0.33", &vat), line("0.33", &vat)];

    // 0.99 at 20% is 0.198: 0.20 once, or 0.066 three times, 0.07 each...
    let total = priced(&lines, TaxRounding::Total);
    assert_eq!(total.tax, eur("0.20"));
    assert_eq!(
        text(total.lines.iter().map(|line| line.tax)),
        ["0.07 EUR", "0.07 EUR", "0.06 EUR"]
    );
    assert_eq!(text(total.taxes.iter().map(|tax| tax.base)), ["0.99 EUR"]);
    adds_up(&total);

    let each = priced(&lines, TaxRounding::Line);
    assert_eq!(each.tax, eur("0.21"));
    assert_eq!(each.total, eur("1.20"));
    adds_up(&each);
}

#[test]
fn the_odd_cents_of_a_rate_go_to_the_lines_with_the_most_cut_off() {
    let vat = [Tax::new("VAT", "19")];
    // Taxes of 0.1881, 1.8981 and 0.0399: 2.1261 is 2.13, and the floors 0.18, 1.89 and 0.03
    // leave 3 cents: one each, largest remainder first.
    let lines = [line("0.99", &vat), line("9.99", &vat), line("0.21", &vat)];
    let total = priced(&lines, TaxRounding::Total);
    assert_eq!(total.tax, eur("2.13"));
    assert_eq!(
        text(total.lines.iter().map(|line| line.tax)),
        ["0.19 EUR", "1.90 EUR", "0.04 EUR"]
    );
    adds_up(&total);

    // Taxes of 0.0019, 0.0076 and 0.0038 are 0.0133, one cent, which goes to the most cut off.
    let lines = [line("0.01", &vat), line("0.04", &vat), line("0.02", &vat)];
    let total = priced(&lines, TaxRounding::Total);
    assert_eq!(total.tax, eur("0.01"));
    assert_eq!(
        text(total.lines.iter().map(|line| line.tax)),
        ["0.00 EUR", "0.01 EUR", "0.00 EUR"]
    );
    adds_up(&total);
}

#[test]
fn a_price_that_includes_its_tax_is_split_into_net_and_tax() {
    let vat = [Tax::new("VAT", "20").inclusive()];
    let one = priced(&[line("120.00", &vat)], TaxRounding::Total);
    assert_eq!(
        (one.subtotal, one.tax, one.total),
        (eur("100.00"), eur("20.00"), eur("120.00"))
    );

    // 9.99 with 20% in it is 8.325 and 1.665: three of them are 4.995 of tax, 5.00 once...
    let lines = [line("9.99", &vat), line("9.99", &vat), line("9.99", &vat)];
    let total = priced(&lines, TaxRounding::Total);
    assert_eq!(
        (total.subtotal, total.tax, total.total),
        (eur("24.97"), eur("5.00"), eur("29.97"))
    );
    assert_eq!(
        text(total.lines.iter().map(|line| line.net)),
        ["8.32 EUR", "8.32 EUR", "8.33 EUR"]
    );
    assert_eq!(text(total.taxes.iter().map(|tax| tax.base)), ["24.97 EUR"]);
    adds_up(&total);

    // ...or 1.67 a line, 5.01, and the total is still what was charged.
    let each = priced(&lines, TaxRounding::Line);
    assert_eq!(
        (each.subtotal, each.tax, each.total),
        (eur("24.96"), eur("5.01"), eur("29.97"))
    );
    adds_up(&each);
}

#[test]
fn several_taxes_on_a_line_are_each_a_percent_of_the_same_price() {
    let taxes = [Tax::new("State tax", "6.25"), Tax::new("City tax", "2.5")];
    let priced = priced(
        &[line("100.00", &taxes), line("10.00", &taxes[..1])],
        TaxRounding::Total,
    );
    assert_eq!(
        text(priced.taxes.iter().map(|tax| tax.amount)),
        ["6.88 EUR", "2.50 EUR"]
    );
    assert_eq!(
        text(priced.taxes.iter().map(|tax| tax.base)),
        ["110.00 EUR", "100.00 EUR"]
    );
    assert_eq!(priced.total, eur("119.38"));
    adds_up(&priced);

    // Included together: 108.75 is 100.00 and both taxes.
    let included = [
        Tax::new("State tax", "6.25").inclusive(),
        Tax::new("City tax", "2.5").inclusive(),
    ];
    let priced = super::price(
        &[line("108.75", &included)],
        eur("0").currency,
        TaxRounding::Total,
        Rounding::HalfUp,
    )
    .unwrap();
    assert_eq!(
        (priced.subtotal, priced.tax, priced.total),
        (eur("100.00"), eur("8.75"), eur("108.75"))
    );
}

#[test]
fn rates_are_kept_apart_and_in_the_order_lines_name_them() {
    let lines = [
        line("10.00", &[Tax::new("VAT", "20")]),
        line("10.00", &[Tax::new("VAT", "5.50")]),
        line("10.00", &[Tax::new("VAT", "20.0")]),
        line("10.00", &[]),
    ];
    let priced = priced(&lines, TaxRounding::Total);
    let labels: Vec<String> = priced.taxes.iter().map(super::TaxTotal::label).collect();
    assert_eq!(labels, ["VAT 20%", "VAT 5.5%"]);
    assert_eq!(
        text(priced.taxes.iter().map(|tax| tax.base)),
        ["20.00 EUR", "10.00 EUR"]
    );
    assert_eq!(priced.total, eur("44.55"));
    adds_up(&priced);
}

#[test]
fn amounts_given_for_a_line_are_kept_as_they_are() {
    let vat = [Tax::new("VAT", "20")];
    let mut given = line("10.00", &vat);
    given.given = Some(vec![eur("2.01")]);
    let priced = priced(&[given, line("0.33", &vat)], TaxRounding::Total);
    assert_eq!(
        text(priced.lines.iter().map(|line| line.tax)),
        ["2.01 EUR", "0.07 EUR"]
    );
    assert_eq!(priced.tax, eur("2.08"));
    adds_up(&priced);
}

#[test]
fn the_rounding_mode_decides_a_tie() {
    let tax = [Tax::new("Tax", "5")];
    let tie = [line("2.50", &tax)];
    let currency = eur("0").currency;
    let half_up = price(&tie, currency, TaxRounding::Total, Rounding::HalfUp).unwrap();
    let half_even = price(&tie, currency, TaxRounding::Total, Rounding::HalfEven).unwrap();
    assert_eq!((half_up.tax, half_even.tax), (eur("0.13"), eur("0.12")));
}

#[test]
fn negative_lines_round_as_the_mode_says_and_still_add_up() {
    let vat = [Tax::new("VAT", "20")];
    let lines = [
        line("10.00", &vat),
        line("-0.33", &vat),
        line("-0.33", &vat),
    ];
    let priced = priced(&lines, TaxRounding::Total);
    // 9.34 at 20% is 1.868...
    assert_eq!(priced.tax, eur("1.87"));
    adds_up(&priced);
}

#[test]
fn a_currency_without_minor_units_rounds_to_whole_units() {
    let tax = [Tax::new("Consumption tax", "10")];
    let yen = |amount| Money::of(amount, "JPY").unwrap();
    let lines: Vec<ToPrice> = (0..3)
        .map(|_| ToPrice {
            description: "line".into(),
            amount: yen(333),
            taxes: tax.to_vec(),
            given: None,
        })
        .collect();
    let priced = price(
        &lines,
        yen(0).currency,
        TaxRounding::Total,
        Rounding::HalfUp,
    )
    .unwrap();
    assert_eq!(priced.tax, yen(100));
    assert_eq!(
        text(priced.lines.iter().map(|line| line.tax)),
        ["34 JPY", "33 JPY", "33 JPY"]
    );
}

#[test]
fn every_invoice_adds_up_to_the_cent() {
    let rates = ["0", "5.5", "7", "8.875", "10", "19", "20", "21", "25"];
    let mut seed = 7_u64;
    let mut next = |below: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    for invoice in 0..300 {
        let lines: Vec<ToPrice> = (0..=next(8))
            .map(|_| {
                let rate = rates[usize::try_from(next(9)).unwrap()];
                let mut tax = Tax::new("Tax", rate);
                if invoice % 3 == 0 {
                    tax = tax.inclusive();
                }
                let cents = i64::try_from(next(100_000)).unwrap() - 5_000;
                ToPrice {
                    description: "line".into(),
                    amount: Money::of_minor(cents, "EUR").unwrap(),
                    taxes: vec![tax],
                    given: None,
                }
            })
            .collect();
        for method in [TaxRounding::Total, TaxRounding::Line] {
            for rounding in [
                Rounding::HalfUp,
                Rounding::HalfEven,
                Rounding::Down,
                Rounding::Up,
            ] {
                adds_up(&price(&lines, eur("0").currency, method, rounding).unwrap());
            }
        }
    }
}

#[test]
fn a_line_in_another_currency_is_refused() {
    let usd = ToPrice {
        description: "Hosting".into(),
        amount: Money::of("10.00", "USD").unwrap(),
        taxes: vec![],
        given: None,
    };
    let refused = price(
        &[usd],
        eur("0").currency,
        TaxRounding::Total,
        Rounding::HalfUp,
    );
    assert!(
        matches!(refused, Err(Error::InvalidLine { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_line_is_its_quantity_at_its_price_less_its_discount() {
    let price = eur("19.99");
    let half_up = Rounding::HalfUp;
    assert_eq!(
        Line::new("Book", price)
            .quantity(3)
            .amount(half_up)
            .unwrap(),
        eur("59.97")
    );
    // 10% of 59.97 is 5.997, so 6.00 off...
    let off = Line::new("Book", price).quantity(3).discount_percent("10");
    assert_eq!(off.amount(half_up).unwrap(), eur("53.97"));
    assert_eq!(
        Line::new("Book", price)
            .discount(eur("4.99"))
            .amount(half_up)
            .unwrap(),
        eur("15.00")
    );
    // 1.5 hours at 33.33 is 49.995...
    let hours = Line::new("Consulting", eur("33.33")).quantity("1.5");
    assert_eq!(hours.amount(half_up).unwrap(), eur("50.00"));
    assert_eq!(hours.amount(Rounding::HalfEven).unwrap(), eur("50.00"));
    assert_eq!(hours.amount(Rounding::Down).unwrap(), eur("49.99"));
}

#[test]
fn a_line_that_isnt_one_says_what_to_give() {
    let price = eur("10.00");
    let message = |line: Line| line.check().unwrap_err().to_string();
    assert!(message(Line::new("Book", price).quantity("1,5")).contains("give a number such as 3"));
    assert!(
        message(Line::new("Book", price).discount_percent("110")).contains("percent from 0 to 100")
    );
    assert!(
        message(Line::new("Book", price).tax(Tax::new("VAT", "-1")))
            .contains("percent from 0 to 100")
    );
    assert!(message(Line::new("Book", price).tax(Tax::new(" ", "20"))).contains("name it"));
    let usd = Money::of("1.00", "USD").unwrap();
    assert!(message(Line::new("Book", price).discount(usd)).contains("one currency"));
}
