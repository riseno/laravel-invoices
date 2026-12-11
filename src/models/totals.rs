//! What an invoice comes to: each line's taxes, each rate's total, and the invoice's, in exact
//! fractions until each amount is rounded once, by the mode the configuration names.

use laravel::numeric::Decimal;
use laravel_currency::{Currency, ExactMoney, Money, Rounding};
use serde::{Deserialize, Serialize};

use crate::{Error, LineTax, Tax};

/// How an invoice's taxes are rounded: `INVOICES_TAX_ROUNDING`.
///
/// - `Total`, the default, works out each rate's tax once, on what the invoice's lines at that
///   rate come to, as EN 16931 does (BR-CO-17) and as German and French invoices expect. Each
///   rate's tax is then shared back over its lines, the odd cents to the largest remainders, so
///   the lines' taxes add up to it.
/// - `Line` rounds each line's tax and adds them up, as US sales tax often is and as
///   laravel-ticketing's orders are.
///
/// ```
/// use laravel_invoices::TaxRounding;
///
/// assert_eq!(serde_json::from_str::<TaxRounding>("\"line\"")?, TaxRounding::Line);
/// # Ok::<_, serde_json::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxRounding {
    /// Each line's tax is rounded on its own.
    Line,
    /// Each rate's tax is rounded once, on the invoice's lines at that rate.
    #[default]
    Total,
}

impl std::str::FromStr for TaxRounding {
    type Err = &'static str;

    /// `total` or `line`, as `INVOICES_TAX_ROUNDING` gives it.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        crate::config::named(text).ok_or("give `total` or `line`")
    }
}

/// One rate's tax on an invoice: what it's on (`base`, the net of the lines it's on) and what it
/// comes to. An invoice keeps one for each rate, in the order its lines first name them.
///
/// ```no_run
/// # fn example(invoice: laravel_invoices::Invoice) {
/// for tax in invoice.taxes.iter() {
///     println!("{} on {}: {}", tax.label(), tax.base, tax.amount);
/// }
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TaxTotal {
    /// The tax's name, such as `VAT`.
    pub name: String,
    /// Its rate in percent, as decimal text.
    pub percent: String,
    /// Whether the prices of its lines include it.
    pub inclusive: bool,
    /// The net of the lines it's on.
    pub base: Money,
    /// What it comes to.
    pub amount: Money,
}

impl TaxTotal {
    /// `VAT 20%`, as invoices show it.
    ///
    /// ```no_run
    /// # fn example(tax: laravel_invoices::TaxTotal) {
    /// println!("{}: {}", tax.label(), tax.amount);
    /// # }
    /// ```
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} {}%", self.name, self.percent)
    }
}

/// A line to price: what it comes to before tax is added, its taxes, and, for a line whose taxes
/// were worked out elsewhere (a credit of an invoice's line, a laravel-ticketing order's), what
/// each of them came to.
pub(crate) struct ToPrice {
    pub description: String,
    pub amount: Money,
    pub taxes: Vec<Tax>,
    pub given: Option<Vec<Money>>,
}

/// A line, priced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PricedLine {
    pub net: Money,
    pub tax: Money,
    pub total: Money,
    pub taxes: Vec<LineTax>,
}

/// An invoice, priced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Priced {
    pub lines: Vec<PricedLine>,
    pub taxes: Vec<TaxTotal>,
    pub subtotal: Money,
    pub tax: Money,
    pub total: Money,
}

/// A rate's tax on the lines that have it: which line and tax each share is, and its exact
/// amount, or the amount it was given.
struct Group {
    key: Tax,
    shares: Vec<(usize, usize, Share)>,
}

enum Share {
    Exact(ExactMoney),
    Given(Money),
}

/// Price `lines` in `currency`.
pub(crate) fn price(
    lines: &[ToPrice],
    currency: Currency,
    method: TaxRounding,
    rounding: Rounding,
) -> Result<Priced, Error> {
    let zero = Money::zero(currency)?;
    let mut groups: Vec<Group> = Vec::new();
    let mut amounts: Vec<Vec<Money>> = Vec::with_capacity(lines.len());
    // Each line's taxes with their percents as numbers write them, `20` for `20.0`...
    let mut keys: Vec<Vec<Tax>> = Vec::with_capacity(lines.len());
    for (at, line) in lines.iter().enumerate() {
        if line.amount.currency != currency {
            return Err(Error::InvalidLine {
                line: line.description.clone(),
                message: format!(
                    "is in {} and the invoice in {currency}: an invoice has one currency",
                    line.amount.currency
                ),
            });
        }
        let rates = line
            .taxes
            .iter()
            .map(Tax::rate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|message| Error::InvalidLine {
                line: line.description.clone(),
                message,
            })?;
        // The price without the taxes it includes, each tax a percent of that same price...
        let included: Decimal = line
            .taxes
            .iter()
            .zip(&rates)
            .filter(|(tax, _)| tax.inclusive)
            .map(|(_, rate)| rate.clone())
            .sum();
        let net = line
            .amount
            .exact()
            .multiply(100)
            .divide(Decimal::from(100) + included);
        amounts.push(vec![zero; line.taxes.len()]);
        let mut line_keys = Vec::with_capacity(line.taxes.len());
        for (index, (tax, rate)) in line.taxes.iter().zip(rates).enumerate() {
            let key = Tax {
                name: tax.name.clone(),
                percent: rate.to_string(),
                inclusive: tax.inclusive,
            };
            let share = match line.given.as_ref().and_then(|given| given.get(index)) {
                Some(given) => Share::Given(*given),
                None => Share::Exact(net.clone().multiply(rate).divide(100)),
            };
            match groups.iter_mut().find(|group| group.key == key) {
                Some(group) => group.shares.push((at, index, share)),
                None => groups.push(Group {
                    key: key.clone(),
                    shares: vec![(at, index, share)],
                }),
            }
            line_keys.push(key);
        }
        keys.push(line_keys);
    }

    for group in &groups {
        let exact: Vec<(usize, usize, &ExactMoney)> = group
            .shares
            .iter()
            .filter_map(|(at, index, share)| match share {
                Share::Exact(exact) => Some((*at, *index, exact)),
                Share::Given(_) => None,
            })
            .collect();
        let rounded = match method {
            TaxRounding::Line => exact
                .iter()
                .map(|(_, _, exact)| (*exact).clone().round(rounding))
                .collect::<Result<Vec<_>, _>>()?,
            TaxRounding::Total => {
                let sum = exact
                    .iter()
                    .fold(zero.exact(), |sum, (_, _, exact)| sum.add((*exact).clone()));
                shares(
                    &exact.iter().map(|(_, _, exact)| *exact).collect::<Vec<_>>(),
                    sum.round(rounding)?,
                )?
            }
        };
        for ((at, index, _), amount) in exact.iter().zip(rounded) {
            amounts[*at][*index] = amount;
        }
        for (at, index, share) in &group.shares {
            if let Share::Given(given) = share {
                amounts[*at][*index] = *given;
            }
        }
    }

    let mut priced = Vec::with_capacity(lines.len());
    for ((line, amounts), keys) in lines.iter().zip(amounts).zip(keys) {
        let tax = add(&amounts, zero)?;
        let included: Vec<Money> = keys
            .iter()
            .zip(&amounts)
            .filter(|(key, _)| key.inclusive)
            .map(|(_, amount)| *amount)
            .collect();
        let net = line.amount.subtract(add(&included, zero)?)?;
        priced.push(PricedLine {
            net,
            tax,
            total: net.add(tax)?,
            taxes: keys
                .into_iter()
                .zip(amounts)
                .map(|(key, amount)| LineTax {
                    name: key.name,
                    percent: key.percent,
                    inclusive: key.inclusive,
                    amount,
                })
                .collect(),
        });
    }

    let mut taxes = Vec::with_capacity(groups.len());
    for group in groups {
        let mut base = zero;
        let mut amount = zero;
        for (at, index, _) in &group.shares {
            base = base.add(priced[*at].net)?;
            amount = amount.add(priced[*at].taxes[*index].amount)?;
        }
        taxes.push(TaxTotal {
            name: group.key.name,
            percent: group.key.percent,
            inclusive: group.key.inclusive,
            base,
            amount,
        });
    }
    let column =
        |of: fn(&PricedLine) -> Money| add(&priced.iter().map(of).collect::<Vec<_>>(), zero);
    Ok(Priced {
        subtotal: column(|line| line.net)?,
        tax: column(|line| line.tax)?,
        total: column(|line| line.total)?,
        lines: priced,
        taxes,
    })
}

/// `amounts` added up, from `zero`.
fn add(amounts: &[Money], zero: Money) -> Result<Money, Error> {
    amounts
        .iter()
        .try_fold(zero, |sum, amount| sum.add(*amount))
        .map_err(Error::from)
}

/// `total` shared over the exact amounts by largest remainder: each gets its amount rounded
/// down, and the minor units left over go one each to those with the most cut off, the earlier
/// on a tie. The shares add up to `total`, which must be within one minor unit a share of the
/// exact amounts' sum, as a rounding of it is.
fn shares(exact: &[&ExactMoney], total: Money) -> Result<Vec<Money>, Error> {
    let mut shares = Vec::with_capacity(exact.len());
    let mut cut = Vec::with_capacity(exact.len());
    for amount in exact {
        let floor = (*amount).clone().round(Rounding::Floor)?;
        // What rounding down cut off, in billionths of a minor unit, to rank the shares by...
        let off = (*amount)
            .clone()
            .subtract(floor)
            .multiply(1_000_000_000)
            .round(Rounding::Floor)?;
        cut.push(off.amount);
        shares.push(floor);
    }
    let floors: i64 = shares.iter().map(|share| share.amount).sum();
    let left = usize::try_from(total.amount - floors)
        .ok()
        .filter(|left| *left <= shares.len())
        .ok_or_else(|| Error::InvalidLine {
            line: "tax".into(),
            message: format!("came to {total}, which isn't a rounding of its lines' taxes"),
        })?;
    let mut order: Vec<usize> = (0..shares.len()).collect();
    order.sort_by_key(|&at| std::cmp::Reverse(cut[at]));
    for &at in order.iter().take(left) {
        shares[at].amount += 1;
    }
    Ok(shares)
}

#[cfg(test)]
mod tests;
