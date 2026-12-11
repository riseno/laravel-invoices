use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::db;
use laravel::numeric::Decimal;
use laravel_currency::{Money, Rounding};

use crate::models::builder::Fixed;
use crate::models::lifecycle::{self, ATTEMPTS};
use crate::{
    Error, Invoice, InvoiceCredited, InvoiceKind, InvoiceLine, InvoiceStatus, Line, Number,
    PendingInvoice,
};

/// A credit note being made for an issued invoice, which [`Invoice::credit`] starts. Awaited
/// alone, it gives back everything left of the invoice. [`quantity`](Self::quantity) gives back
/// some of a line, at its share of the line's price, discount and taxes, and [`line`](Self::line)
/// a line of its own, such as a goodwill credit. The credit note is issued in its own series,
/// `credit_note`, in the same transaction.
///
/// An invoice is never credited more than its total, nor a line more than its quantity, on any
/// number of servers: the credit takes the invoice's row first, so credits of one invoice take
/// turns. Crediting what's left of a line gives back exactly what's left of its amounts, so
/// crediting everything gives back the invoice's totals to the cent.
///
/// ```no_run
/// use laravel_currency::Money;
/// use laravel_invoices::{Line, Tax};
///
/// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
/// let all = invoice.credit().await?;
/// let returned = invoice.credit().quantity(1, 2).notes("Two returned").await?;
/// let goodwill = invoice
///     .credit()
///     .line(Line::new("Goodwill", Money::of("10.00", "EUR")?).tax(Tax::new("VAT", "20")))
///     .await?;
/// # Ok(()) }
/// ```
#[must_use = "a credit note does nothing until it's awaited"]
pub struct CreditNote {
    invoice: Invoice,
    quantities: Vec<(usize, String)>,
    /// Lines of its own, with their amounts when they were worked out elsewhere.
    lines: Vec<(Line, Option<Fixed>)>,
    notes: Option<String>,
    /// The record it's made from, such as a laravel-ticketing refund.
    source: Option<(&'static str, i64)>,
}

impl Invoice {
    /// Start a credit note correcting this issued or paid invoice: see [`CreditNote`].
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let credit_note = invoice.credit().notes("Cancelled order").await?;
    /// # Ok(()) }
    /// ```
    pub fn credit(&self) -> CreditNote {
        CreditNote {
            invoice: self.clone(),
            quantities: Vec::new(),
            lines: Vec::new(),
            notes: None,
            source: None,
        }
    }
}

impl CreditNote {
    /// Give back `quantity` of the invoice's line `number`, counting from 1 as the invoice shows
    /// them, at its share of the line.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let credit_note = invoice.credit().quantity(2, "0.5").await?;
    /// # Ok(()) }
    /// ```
    pub fn quantity(mut self, number: usize, quantity: impl Number) -> Self {
        self.quantities.push((number, quantity.into_text()));
        self
    }

    /// Give back a line of its own, priced as an invoice's line is, such as a goodwill amount
    /// with the tax it carries.
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::Line;
    ///
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let credit_note = invoice.credit().line(Line::new("Late delivery", Money::of("15.00", "EUR")?)).await?;
    /// # Ok(()) }
    /// ```
    pub fn line(mut self, line: Line) -> Self {
        self.lines.push((line, None));
        self
    }

    /// Notes the credit note shows, such as why it was made.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let credit_note = invoice.credit().notes("Order cancelled by the customer").await?;
    /// # Ok(()) }
    /// ```
    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    /// A line whose amounts were worked out elsewhere, such as a laravel-ticketing refund's.
    #[cfg_attr(
        not(feature = "ticketing"),
        allow(dead_code, reason = "only the ticketing feature gives these")
    )]
    pub(crate) fn fixed_line(mut self, line: Line, fixed: Fixed) -> Self {
        self.lines.push((line, Some(fixed)));
        self
    }

    /// The record it's made from, of which it's the only one.
    #[cfg_attr(
        not(feature = "ticketing"),
        allow(dead_code, reason = "only the ticketing feature gives one")
    )]
    pub(crate) fn source(mut self, table: &'static str, id: i64) -> Self {
        self.source = Some((table, id));
        self
    }

    async fn issue(self) -> laravel::Result<Invoice> {
        let credit_note =
            db::transaction_with_attempts(ATTEMPTS, async |_| self.issue_in_transaction().await)
                .await?;
        lifecycle::after_issue(&credit_note).await?;
        Ok(credit_note)
    }

    async fn issue_in_transaction(&self) -> laravel::Result<Invoice> {
        let id = self.invoice.id;
        // The invoice's row first, so credits of one invoice take turns and each sees the
        // credit notes before it...
        let invoice = Invoice::locked(id).await?;
        let creditable = invoice.kind == InvoiceKind::Invoice
            && matches!(invoice.status, InvoiceStatus::Issued | InvoiceStatus::Paid);
        if !creditable {
            let message = match (invoice.kind, invoice.status) {
                (InvoiceKind::CreditNote, _) => {
                    "a credit note isn't credited: issue an invoice for what it gave back too much"
                }
                (_, InvoiceStatus::Draft) => {
                    "it's a draft: change it, or delete it, as it was never issued"
                }
                _ => "it's void, so there's nothing to give back",
            };
            return Err(invoice.refuse("credited", message).into());
        }
        let lines = invoice.lines().order_by(InvoiceLine::id).get().await?;
        let credited = InvoiceLine::query()
            .filter(
                InvoiceLine::credits_line_id
                    .is_in(lines.iter().map(|line| line.id).collect::<Vec<_>>()),
            )
            .get()
            .await?;
        let rounding = crate::InvoicesConfig::current().rounding()?;
        let mut pending = PendingInvoice::credit_note_of(&invoice);
        if let Some(notes) = &self.notes {
            pending = pending.notes(notes.clone());
        }
        if let Some((table, id)) = self.source {
            pending = pending.source(table, id);
        }

        // A line asked for twice would be given back twice from what was left before...
        for (at, (number, _)) in self.quantities.iter().enumerate() {
            if self.quantities[..at]
                .iter()
                .any(|(asked, _)| asked == number)
            {
                return Err(over(
                    &invoice,
                    format!("can't credit line {number} twice in one credit note: give its quantity once"),
                )
                .into());
            }
        }

        // Nothing asked for is everything left of every line...
        let asked: Vec<(usize, Option<&str>)> =
            if self.quantities.is_empty() && self.lines.is_empty() {
                (1..=lines.len()).map(|number| (number, None)).collect()
            } else {
                self.quantities
                    .iter()
                    .map(|(number, quantity)| (*number, Some(quantity.as_str())))
                    .collect()
            };
        let mut any = !self.lines.is_empty();
        for (number, quantity) in asked {
            let line = number
                .checked_sub(1)
                .and_then(|at| lines.get(at))
                .ok_or_else(|| {
                    over(
                        &invoice,
                        format!(
                            "has {} lines, so it has no line {number}: number them from 1",
                            lines.len()
                        ),
                    )
                })?;
            let before: Vec<&InvoiceLine> = credited
                .iter()
                .filter(|credit| credit.credits_line_id == Some(line.id))
                .collect();
            let Some((credit, fixed)) = share(&invoice, line, &before, quantity, rounding)? else {
                continue;
            };
            pending = pending.fixed_line(credit, fixed);
            any = true;
        }
        for (line, fixed) in &self.lines {
            pending = match fixed {
                Some(fixed) => pending.fixed_line(line.clone(), fixed.clone()),
                None => pending.line(line.clone()),
            };
        }
        if !any {
            return Err(over(
                &invoice,
                "has nothing left to credit: its credit notes gave back all of it".to_owned(),
            )
            .into());
        }

        let draft = pending.insert().await?;
        let credit_note = lifecycle::issue(draft.id, InvoiceKind::CreditNote).await?;
        if !credit_note.total.is_positive() {
            return Err(over(
                &invoice,
                format!(
                    "can't be credited {}: a credit note gives money back, so charge for more with an invoice",
                    credit_note.total
                ),
            )
            .into());
        }
        let after = invoice
            .credited
            .add(credit_note.total)
            .map_err(Error::from)?;
        if after.greater_than(invoice.total).map_err(Error::from)? {
            return Err(over(
                &invoice,
                format!(
                    "has {} left to credit, and this credit note comes to {}: credit less",
                    invoice.creditable().map_err(Error::from)?,
                    credit_note.total
                ),
            )
            .into());
        }
        Invoice::query()
            .filter(Invoice::id.eq(id))
            .update()
            .credited(after)
            .await?;
        let invoice = Invoice::find_or_fail(id).await?;
        InvoiceCredited {
            invoice,
            credit_note: credit_note.clone(),
        }
        .dispatch()
        .await?;
        Ok(credit_note)
    }
}

impl IntoFuture for CreditNote {
    type Output = laravel::Result<Invoice>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.issue())
    }
}

fn over(invoice: &Invoice, message: String) -> Error {
    Error::OverCredit {
        invoice: invoice.name(),
        message,
    }
}

/// The share of `line` that `quantity` of it is (`None` for all that's left) after the credits
/// `before`, as a line and its fixed amounts; `None` when nothing is left of it to give back.
fn share(
    invoice: &Invoice,
    line: &InvoiceLine,
    before: &[&InvoiceLine],
    quantity: Option<&str>,
    rounding: Rounding,
) -> Result<Option<(Line, Fixed)>, Error> {
    let number = |text: &str| text.trim().parse::<Decimal>().ok();
    let whole = number(&line.quantity).unwrap_or_default();
    let given: Decimal = before
        .iter()
        .filter_map(|credit| number(&credit.quantity))
        .sum();
    let left = whole.clone() - given;
    let asked = match quantity {
        None if left <= Decimal::from(0) => return Ok(None),
        None => left.clone(),
        Some(quantity) => number(quantity).ok_or_else(|| {
            over(
                invoice,
                format!(
                    "can't credit `{quantity}` of `{}`: give a number such as 1 or \"0.5\"",
                    line.description
                ),
            )
        })?,
    };
    if asked <= Decimal::from(0) || asked > left {
        return Err(over(
            invoice,
            format!(
                "has {} of `{}` left to credit, so it can't credit {}",
                left.normalized(),
                line.description,
                asked.normalized()
            ),
        ));
    }

    // Each amount's share: what's left of it for the rest of the line, so the shares add up to
    // the line exactly, or else its part of the whole line, rounded...
    let last = asked == left;
    let cut = |of: Money, credited: Vec<Money>| -> Result<Money, Error> {
        if last {
            return credited
                .into_iter()
                .try_fold(of, |left, amount| left.subtract(amount))
                .map_err(Error::from);
        }
        Ok(of
            .exact()
            .multiply(asked.clone())
            .divide(whole.clone())
            .round(rounding)?)
    };
    let amount = cut(
        line.amount,
        before.iter().map(|credit| credit.amount).collect(),
    )?;
    let discount = cut(
        line.discount,
        before.iter().map(|credit| credit.discount).collect(),
    )?;
    let mut taxes = Vec::with_capacity(line.taxes.len());
    for (index, tax) in line.taxes.iter().enumerate() {
        let credited: Vec<Money> = before
            .iter()
            .filter_map(|credit| credit.taxes.get(index).map(|tax| tax.amount))
            .collect();
        taxes.push(cut(tax.amount, credited)?);
    }
    let mut credit = line.to_line();
    credit.quantity = asked.normalized().to_string();
    credit.discount = Some(discount);
    credit.discount_percent = None;
    Ok(Some((
        credit,
        Fixed {
            amount,
            discount,
            taxes,
            credits_line_id: Some(line.id),
        },
    )))
}
