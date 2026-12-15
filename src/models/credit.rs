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
/// some of one of its lines, at its share of the line's price, discount and taxes, and
/// [`line`](Self::line) a line of its own, such as a goodwill credit. The credit note is issued in its own series,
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
/// let lines = invoice.lines().get().await?;
/// let returned = invoice.credit().quantity(&lines[0], 2).notes("Two returned").await?;
/// let goodwill = invoice
///     .credit()
///     .line(Line::new("Goodwill", Money::of("10.00", "EUR")?).tax(Tax::new("VAT", "20")))
///     .await?;
/// # Ok(()) }
/// ```
#[must_use = "a credit note does nothing until it's awaited"]
pub struct CreditNote {
    invoice: Invoice,
    /// The lines asked for, by id and description, and how many of each.
    quantities: Vec<(i64, String, String)>,
    /// Lines of its own, with their amounts when they were worked out elsewhere.
    lines: Vec<(Line, Option<Fixed>)>,
    notes: Option<String>,
    /// The record it's made for, such as a refund.
    source: Option<(String, i64)>,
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
    /// Give back `quantity` of `line`, one of the invoice's [`lines`](Invoice::lines), at its
    /// share of the line.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let hosting = &invoice.lines().get().await?[1];
    /// let credit_note = invoice.credit().quantity(hosting, "0.5").await?;
    /// # Ok(()) }
    /// ```
    pub fn quantity(mut self, line: &InvoiceLine, quantity: impl Number) -> Self {
        self.quantities
            .push((line.id, line.description.clone(), quantity.into_text()));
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

    /// Give back a line of its own whose taxes were worked out elsewhere, such as a refund
    /// Stripe Tax computed, kept as they are: see
    /// [`PendingInvoice::fixed_line`].
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::{Line, Tax};
    ///
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let credit_note = invoice
    ///     .credit()
    ///     .fixed_line(
    ///         Line::new("Hoodie", Money::of("40.00", "USD")?).tax(Tax::new("Sales tax", "8.875")),
    ///         [Money::of("3.55", "USD")?],
    ///     )
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn fixed_line(self, line: Line, taxes: impl IntoIterator<Item = Money>) -> Self {
        self.given(
            line,
            Fixed {
                amounts: None,
                taxes: taxes.into_iter().collect(),
                credits_line_id: None,
            },
        )
    }

    /// A line with its `fixed` amounts.
    pub(crate) fn given(mut self, line: Line, fixed: Fixed) -> Self {
        self.lines.push((line, Some(fixed)));
        self
    }

    /// The record it's made for, such as your shop's refund, by its table and key: it's that
    /// record's only credit note, as [`PendingInvoice::source`] says, so the same refund
    /// credited again fails with [`Error::AlreadyIssued`], naming the first.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice, refund_id: i64) -> laravel::Result<()> {
    /// let credit_note = invoice.credit().source("shop_refunds", refund_id).await?;
    /// # Ok(()) }
    /// ```
    pub fn source(mut self, table: impl Into<String>, id: i64) -> Self {
        self.source = Some((table.into(), id));
        self
    }

    async fn issue(self) -> laravel::Result<Invoice> {
        let series = InvoiceKind::CreditNote.series();
        crate::numbering::prepare(series, self.invoice.organization_id).await?;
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
            let (message, hint) = match (invoice.kind, invoice.status) {
                (InvoiceKind::CreditNote, _) => (
                    "a credit note isn't credited",
                    "issue an invoice for what it gave back too much",
                ),
                (_, InvoiceStatus::Draft) => (
                    "it's a draft",
                    "change it, or delete it, as it was never issued",
                ),
                _ => ("it's void, so there's nothing to give back", ""),
            };
            return Err(invoice.refuse("credited", message, hint).into());
        }
        let lines = invoice.lines().get().await?;
        let credited = InvoiceLine::query()
            .filter(
                InvoiceLine::credits_line_id
                    .is_in(lines.iter().map(|line| line.id).collect::<Vec<_>>()),
            )
            .get()
            .await?;
        let rounding = crate::InvoicesConfig::current().rounding;
        let mut pending = PendingInvoice::credit_note_of(&invoice);
        if let Some(notes) = &self.notes {
            pending = pending.notes(notes.clone());
        }
        if let Some((table, id)) = &self.source {
            pending = pending.source(table.clone(), *id);
        }

        // A line asked for twice would be given back twice from what was left before...
        for (at, (id, description, _)) in self.quantities.iter().enumerate() {
            if self.quantities[..at].iter().any(|(asked, ..)| asked == id) {
                return Err(over(
                    &invoice,
                    format!("can't credit `{description}` twice in one credit note: give its quantity once"),
                )
                .into());
            }
        }

        // Nothing asked for is everything left of every line...
        let mut asked: Vec<(&InvoiceLine, Option<&str>)> = Vec::new();
        if self.quantities.is_empty() && self.lines.is_empty() {
            asked.extend(lines.iter().map(|line| (line, None)));
        }
        for (id, description, quantity) in &self.quantities {
            let line = lines.iter().find(|line| line.id == *id).ok_or_else(|| {
                over(
                    &invoice,
                    format!("has no line `{description}`: credit one of its own lines"),
                )
            })?;
            asked.push((line, Some(quantity.as_str())));
        }
        let mut any = !self.lines.is_empty();
        for (line, quantity) in asked {
            let before: Vec<&InvoiceLine> = credited
                .iter()
                .filter(|credit| credit.credits_line_id == Some(line.id))
                .collect();
            let Some((credit, fixed)) = share(&invoice, line, &before, quantity, rounding)? else {
                continue;
            };
            pending = pending.given(credit, fixed);
            any = true;
        }
        for (line, fixed) in &self.lines {
            pending = match fixed {
                Some(fixed) => pending.given(line.clone(), fixed.clone()),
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
    if asked <= Decimal::from(0) {
        return Err(over(
            invoice,
            format!(
                "can't credit {} of `{}`: credit more than 0 of it",
                asked.normalized(),
                line.description
            ),
        ));
    }
    if asked > left {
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
            amounts: Some((amount, discount)),
            taxes,
            credits_line_id: Some(line.id),
        },
    )))
}
