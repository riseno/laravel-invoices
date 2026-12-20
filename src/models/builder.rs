use laravel::db::{self, Json};
use laravel::time::civil::Date;
use laravel_currency::{Currency, Money, Rounding};

use crate::config::InvoicesConfig;
use crate::models::totals::{self, Priced, ToPrice};
use crate::{
    Error, IntoBuyer, IntoSeller, Invoice, InvoiceKind, InvoiceLine, Line, LineTax, Party,
};

/// An invoice being made, which [`Invoice::make`] starts: [`issue`](Self::issue) it, or
/// [`save`](Self::save) it as a draft to finish later.
///
/// ```no_run
/// use laravel::time::civil::date;
/// use laravel_currency::Money;
/// use laravel_invoices::{Invoice, Line, Tax};
///
/// # async fn example(user: impl laravel_invoices::HasInvoices) -> laravel::Result<()> {
/// let vat = Tax::new("VAT", "20");
/// let invoice = Invoice::make()
///     .buyer(&user)
///     .line(Line::new("Design", Money::of("800.00", "EUR")?).tax(vat.clone()))
///     .line(Line::new("Hosting", Money::of("20.00", "EUR")?).quantity(12).unit("month").tax(vat))
///     .supplied_on(date(2026, 11, 30))
///     .due_in(14)
///     .payment_terms("Bank transfer to FR76 3000 6000 0112 3456 7890 189")
///     .notes("Thank you for your business.")
///     .issue()
///     .await?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, Default)]
#[must_use = "an invoice does nothing until it's issued or saved"]
pub struct PendingInvoice {
    kind: InvoiceKind,
    series: Option<String>,
    seller: Option<Party>,
    organization: Option<i64>,
    buyer: Option<(Party, Option<(String, i64)>)>,
    lines: Vec<(Line, Option<Fixed>)>,
    currency: Option<Currency>,
    supply_date: Option<Date>,
    due_date: Option<Date>,
    due_days: Option<i64>,
    notes: Option<String>,
    payment_terms: Option<String>,
    credited_invoice: Option<i64>,
    source: Option<(String, i64)>,
    /// Why a seller given to it can't sell, returned when it's saved or issued.
    refused: Option<Error>,
}

impl PendingInvoice {
    /// Who it's made out to: a model that [`HasInvoices`](crate::HasInvoices), whose
    /// `user.invoices()` then finds it, or a [`Party`].
    ///
    /// ```no_run
    /// use laravel_invoices::{Invoice, Party};
    ///
    /// # fn example(user: impl laravel_invoices::HasInvoices) {
    /// let invoice = Invoice::make().buyer(&user);
    /// let invoice = Invoice::make().buyer(Party::new("Acme SARL").tax_id("FR12345678901"));
    /// # }
    /// ```
    pub fn buyer(mut self, buyer: impl IntoBuyer) -> Self {
        let (party, model) = buyer.into_buyer();
        self.buyer = Some((party, model.map(|(table, id)| (table.to_owned(), id))));
        self
    }

    /// Who sells, in place of `INVOICES_SELLER_*`: a [`Party`], or with the `organization`
    /// feature an organization, whose invoices are numbered apart. An organization whose
    /// settings can't be a seller's details fails [`save`](Self::save) and
    /// [`issue`](Self::issue) with [`Error::Config`] naming the setting.
    ///
    /// ```no_run
    /// use laravel_invoices::{Invoice, Party};
    ///
    /// let invoice = Invoice::make().seller(Party::new("Studio Nord GmbH").tax_id("DE123456789"));
    /// ```
    pub fn seller(mut self, seller: impl IntoSeller) -> Self {
        match seller.into_seller() {
            Ok((party, organization)) => {
                self.seller = Some(party);
                if organization.is_some() {
                    self.organization = organization;
                }
            }
            Err(error) => self.refused = Some(error),
        }
        self
    }

    /// Number it for the seller organization `id`, apart from other organizations' invoices,
    /// as `seller(&organization)` does with the `organization` feature.
    ///
    /// ```no_run
    /// use laravel_invoices::{Invoice, Party};
    ///
    /// # fn example(team_id: i64) {
    /// let invoice = Invoice::make().seller(Party::new("Team A Ltd")).organization(team_id);
    /// # }
    /// ```
    pub fn organization(mut self, id: i64) -> Self {
        self.organization = Some(id);
        self
    }

    /// A line. Call it again for the next; the invoice shows them in this order.
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::{Invoice, Line};
    ///
    /// # fn example() -> Result<(), laravel_currency::Error> {
    /// let invoice = Invoice::make().line(Line::new("Hosting", Money::of("20.00", "EUR")?));
    /// # Ok(()) }
    /// ```
    pub fn line(mut self, line: Line) -> Self {
        self.lines.push((line, None));
        self
    }

    /// Several lines, in order.
    ///
    /// ```no_run
    /// # fn example(lines: Vec<laravel_invoices::Line>) {
    /// let invoice = laravel_invoices::Invoice::make().lines(lines);
    /// # }
    /// ```
    pub fn lines(mut self, lines: impl IntoIterator<Item = Line>) -> Self {
        self.lines
            .extend(lines.into_iter().map(|line| (line, None)));
        self
    }

    /// The record it's made for, such as your shop's order, by its table and key: it's that
    /// record's only invoice or credit note, so a second for it fails
    /// [`save`](Self::save) and [`issue`](Self::issue) with [`Error::AlreadyIssued`], naming
    /// the first, on any number of servers, and a listener or webhook delivered twice takes
    /// that as done. [`Invoice::of_source`] finds it. Give a refund's credit note the refund,
    /// not its order, as one record names one document.
    ///
    /// ```no_run
    /// # fn example(order_id: i64) {
    /// let invoice = laravel_invoices::Invoice::make().source("shop_orders", order_id);
    /// # }
    /// ```
    pub fn source(mut self, table: impl Into<String>, id: i64) -> Self {
        self.source = Some((table.into(), id));
        self
    }

    /// A line whose taxes were worked out elsewhere, such as by Stripe Tax: `taxes` is what
    /// each of the line's taxes came to, in order, which the invoice keeps whatever
    /// `INVOICES_TAX_ROUNDING` says, so it comes to what was charged to the cent. The line's
    /// amount is its own, its quantity at its unit price less its discount. Give one amount
    /// for each of its taxes, in its currency and on its side of zero, or `save` and `issue`
    /// fail with [`Error::InvalidLine`].
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::{Invoice, Line, Tax};
    ///
    /// # fn example() -> Result<(), laravel_currency::Error> {
    /// let invoice = Invoice::make().fixed_line(
    ///     Line::new("Hoodie", Money::of("40.00", "USD")?).tax(Tax::new("Sales tax", "8.875")),
    ///     [Money::of("3.55", "USD")?],
    /// );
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

    /// The currency, for a draft saved without lines; otherwise it's its lines'.
    ///
    /// ```no_run
    /// # fn example() -> Result<(), laravel_currency::Error> {
    /// let invoice = laravel_invoices::Invoice::make().currency(laravel_currency::Currency::of("EUR")?);
    /// # Ok(()) }
    /// ```
    pub fn currency(mut self, currency: Currency) -> Self {
        self.currency = Some(currency);
        self
    }

    /// Number it in another series the provider was given, such as one per shop.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().series("pos");
    /// ```
    pub fn series(mut self, name: impl Into<String>) -> Self {
        self.series = Some(name.into());
        self
    }

    /// When the goods or services were supplied, which the invoice shows when it isn't its
    /// issue date.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().supplied_on(laravel::time::civil::date(2026, 11, 30));
    /// ```
    pub fn supplied_on(mut self, date: Date) -> Self {
        self.supply_date = Some(date);
        self
    }

    /// Due `days` after it's issued, in place of `INVOICES_DUE_DAYS`.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().due_in(14);
    /// ```
    pub fn due_in(mut self, days: u16) -> Self {
        self.due_days = Some(days.into());
        self.due_date = None;
        self
    }

    /// Due on `date`.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().due_on(laravel::time::civil::date(2027, 1, 31));
    /// ```
    pub fn due_on(mut self, date: Date) -> Self {
        self.due_date = Some(date);
        self.due_days = None;
        self
    }

    /// Notes the invoice shows under its lines.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().notes("Thank you for your business.");
    /// ```
    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    /// How to pay, such as the bank account or `Net 30`.
    ///
    /// ```no_run
    /// let invoice = laravel_invoices::Invoice::make().payment_terms("Net 30, by bank transfer");
    /// ```
    pub fn payment_terms(mut self, terms: impl Into<String>) -> Self {
        self.payment_terms = Some(terms.into());
        self
    }

    pub(crate) fn credit_note_of(invoice: &Invoice) -> Self {
        Self {
            kind: InvoiceKind::CreditNote,
            seller: Some(invoice.seller.clone()),
            organization: invoice.organization_id,
            buyer: Some((
                invoice.buyer.clone(),
                invoice.buyer_type.clone().zip(invoice.buyer_id),
            )),
            currency: Some(invoice.currency()),
            credited_invoice: Some(invoice.id),
            ..Self::default()
        }
    }

    /// Keep it as a draft, with its totals worked out, to change and issue later.
    ///
    /// ```no_run
    /// # async fn example(pending: laravel_invoices::PendingInvoice) -> laravel::Result<()> {
    /// let draft = pending.save().await?;
    /// assert!(draft.is_draft());
    /// # Ok(()) }
    /// ```
    pub async fn save(self) -> laravel::Result<Invoice> {
        db::transaction(async |_| self.clone().insert().await).await
    }

    /// Keep it and issue it, in one transaction: it gets the next number in its series, and
    /// its totals are worked out and never change after. See [`Invoice::issue`].
    ///
    /// ```no_run
    /// # async fn example(pending: laravel_invoices::PendingInvoice) -> laravel::Result<()> {
    /// let invoice = pending.issue().await?;
    /// println!("{}", invoice.name());
    /// # Ok(()) }
    /// ```
    pub async fn issue(self) -> laravel::Result<Invoice> {
        let series = self.series.as_deref().unwrap_or_else(|| self.kind.series());
        crate::numbering::prepare(series, self.organization).await?;
        let invoice =
            db::transaction_with_attempts(crate::models::lifecycle::ATTEMPTS, async |_| {
                let draft = self.clone().insert().await?;
                crate::models::lifecycle::issue(draft.id, self.kind).await
            })
            .await?;
        crate::models::lifecycle::after_issue(&invoice).await?;
        Ok(invoice)
    }

    /// Insert the draft and its lines.
    pub(crate) async fn insert(self) -> laravel::Result<Invoice> {
        if let Some(refused) = self.refused {
            return Err(refused.into());
        }
        let config = InvoicesConfig::current();
        let currency = match (self.currency, self.lines.first()) {
            (Some(currency), _) => currency,
            (None, Some((line, _))) => line.unit_price.currency,
            (None, None) => {
                return Err(Error::Incomplete {
                    invoice: "A draft".into(),
                    message: "it has no lines and no currency".into(),
                    hint: "give it a line, or a currency with .currency(..) to add lines later"
                        .into(),
                }
                .into());
            }
        };
        let zero = Money::zero(currency).map_err(Error::from)?;
        let (buyer, model) = self.buyer.unwrap_or_default();
        let source = self.source.clone();
        // In a savepoint, so the transaction goes on to name the record's document: PostgreSQL
        // aborts a transaction at a unique violation. (SQLite on 0.3 also needed this write
        // before any read; 0.4's `BEGIN IMMEDIATE` doesn't.)
        let created = db::transaction(async |_| {
            Invoice::create()
                .kind(self.kind)
                .series(self.series.unwrap_or_else(|| self.kind.series().to_owned()))
                .seller(self.seller.unwrap_or_else(|| config.seller()))
                .organization_id(self.organization)
                .credited_invoice_id(self.credited_invoice)
                .buyer(buyer)
                .buyer_type(model.as_ref().map(|(table, _)| table.clone()))
                .buyer_id(model.map(|(_, id)| id))
                .source_type(self.source.as_ref().map(|(table, _)| table.clone()))
                .source_id(self.source.map(|(_, id)| id))
                .supply_date(self.supply_date)
                .due_date(self.due_date)
                .due_days(self.due_days)
                .notes(self.notes)
                .payment_terms(self.payment_terms)
                .subtotal(zero)
                .tax(zero)
                .total(zero)
                .credited(zero)
                .taxes(Json(Vec::new()))
                .await
        })
        .await;
        let invoice = match (created, source) {
            (Ok(invoice), _) => invoice,
            // This record's document is made already, here or on another server...
            (Err(error), Some((table, id))) if db::is_unique_violation(&error) => {
                let invoice = match Invoice::of_source(&table, id).await? {
                    Some(made) => made.name(),
                    None => format!(
                        "The {} of {table} {id}",
                        self.kind.to_string().to_lowercase()
                    ),
                };
                return Err(Error::AlreadyIssued { invoice }.into());
            }
            (Err(error), _) => return Err(error),
        };
        for (line, fixed) in self.lines {
            add(&invoice, line, fixed, &config).await?;
        }
        reprice(&invoice, &config).await?;
        Invoice::find_or_fail(invoice.id).await
    }
}

impl Invoice {
    /// Add a line to a draft, and work its totals out again.
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::Line;
    ///
    /// # async fn example(draft: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let line = draft.add_line(Line::new("Setup", Money::of("150.00", "EUR")?)).await?;
    /// # Ok(()) }
    /// ```
    pub async fn add_line(&self, line: Line) -> laravel::Result<InvoiceLine> {
        if !self.is_draft() {
            return Err(self.issued().into());
        }
        let config = InvoicesConfig::current();
        db::transaction(async |_| {
            let added = add(self, line.clone(), None, &config).await?;
            reprice(self, &config).await?;
            InvoiceLine::find_or_fail(added.id).await
        })
        .await
    }

    /// The draft's lines priced as they are now, before it's issued.
    pub(crate) async fn priced(
        &self,
        config: &InvoicesConfig,
    ) -> laravel::Result<(Vec<InvoiceLine>, Priced)> {
        let lines = self.lines().get().await?;
        let lines = derive(lines, config.rounding)?;
        let priced = price(self, &lines, config)?;
        Ok((lines, priced))
    }
}

/// What a line comes to when it was worked out elsewhere: a line given with
/// [`fixed_line`](PendingInvoice::fixed_line), a credit note's share of an invoice's line, or a
/// laravel-ticketing refund's.
#[derive(Clone, Debug)]
pub(crate) struct Fixed {
    /// What the line comes to and its discount, when they aren't its own.
    pub amounts: Option<(Money, Money)>,
    /// One for each of the line's taxes.
    pub taxes: Vec<Money>,
    pub credits_line_id: Option<i64>,
}

/// Insert `line` into `invoice`, with its `fixed` amounts if it has them.
pub(crate) async fn add(
    invoice: &Invoice,
    line: Line,
    fixed: Option<Fixed>,
    config: &InvoicesConfig,
) -> laravel::Result<InvoiceLine> {
    line.check()?;
    let rounding = config.rounding;
    let (amount, discount) = match fixed.as_ref().and_then(|fixed| fixed.amounts) {
        Some(amounts) => amounts,
        None => (line.amount(rounding)?, line.discount_amount(rounding)?),
    };
    if let Some(fixed) = &fixed {
        if fixed.taxes.len() != line.taxes.len() {
            return Err(line
                .invalid(format!(
                    "takes an amount for each of its taxes, in order, and was given {} for {}",
                    fixed.taxes.len(),
                    line.taxes.len()
                ))
                .into());
        }
        for tax in &fixed.taxes {
            if tax.currency != amount.currency {
                return Err(line
                    .invalid(format!(
                        "has a tax of {tax} and comes to {amount}: give its taxes in its currency"
                    ))
                    .into());
            }
            if tax.amount.signum() * amount.amount.signum() < 0 {
                return Err(line
                    .invalid(format!(
                        "has a tax of {tax} and comes to {amount}: a tax is on its line's side of zero"
                    ))
                    .into());
            }
        }
    }
    if amount.currency != invoice.currency() {
        return Err(line
            .invalid(format!(
                "is in {} and the invoice in {}: an invoice has one currency",
                amount.currency,
                invoice.currency()
            ))
            .into());
    }
    let zero = Money::zero(amount.currency).map_err(Error::from)?;
    let taxes: Vec<LineTax> = line
        .taxes
        .iter()
        .enumerate()
        .map(|(index, tax)| LineTax {
            name: tax.name.clone(),
            percent: tax.rate().map(|rate| rate.to_string()).unwrap_or_default(),
            inclusive: tax.inclusive,
            amount: fixed.as_ref().map_or(zero, |fixed| fixed.taxes[index]),
        })
        .collect();
    InvoiceLine::create()
        .invoice_id(invoice.id)
        .description(line.description.clone())
        .quantity(line.quantity_number()?.normalized().to_string())
        .unit(line.unit.clone())
        .unit_price(line.unit_price)
        .discount(discount)
        .discount_percent(
            line.discount_percent
                .as_deref()
                .and_then(crate::models::line::percent)
                .map(|percent| percent.to_string()),
        )
        .amount(amount)
        .net(amount)
        .tax(zero)
        .total(amount)
        .taxes(Json(taxes))
        .fixed(fixed.is_some())
        .credits_line_id(fixed.and_then(|fixed| fixed.credits_line_id))
        .await
}

/// `lines` priced as the invoice's settings say, the lines whose taxes are given kept as they are.
pub(crate) fn price(
    invoice: &Invoice,
    lines: &[InvoiceLine],
    config: &InvoicesConfig,
) -> Result<Priced, Error> {
    let to_price: Vec<ToPrice> = lines
        .iter()
        .map(|line| ToPrice {
            description: line.description.clone(),
            amount: line.amount,
            taxes: line.taxes.iter().map(LineTax::tax).collect(),
            given: line
                .fixed
                .then(|| line.taxes.iter().map(|tax| tax.amount).collect()),
        })
        .collect();
    totals::price(
        &to_price,
        invoice.currency(),
        config.tax_rounding,
        config.rounding,
    )
}

/// Write `invoice`'s lines and totals as they're priced now.
pub(crate) async fn reprice(invoice: &Invoice, config: &InvoicesConfig) -> laravel::Result<Priced> {
    let (lines, priced) = invoice.priced(config).await?;
    write(invoice, &lines, &priced).await?;
    Ok(priced)
}

/// `lines` as their own fields price them: a fixed line's amounts as given, and any other's
/// worked out again from its quantity, unit price and discount, as a draft's line may have been
/// changed through the model since it was added.
pub(crate) fn derive(
    mut lines: Vec<InvoiceLine>,
    rounding: Rounding,
) -> Result<Vec<InvoiceLine>, Error> {
    for line in lines.iter_mut().filter(|line| !line.fixed) {
        let given = line.to_line();
        given.check()?;
        line.discount = given.discount_amount(rounding)?;
        line.amount = given.amount(rounding)?;
    }
    Ok(lines)
}

/// Store what `priced` says `lines` and `invoice` come to, past the hooks, which only refuse it
/// on an issued invoice, as the caller has checked this one is or is being issued.
pub(crate) async fn write(
    invoice: &Invoice,
    lines: &[InvoiceLine],
    priced: &Priced,
) -> laravel::Result<()> {
    for (line, priced) in lines.iter().zip(&priced.lines) {
        InvoiceLine::query()
            .filter(InvoiceLine::id.eq(line.id))
            .update()
            .discount(line.discount)
            .amount(line.amount)
            .net(priced.net)
            .tax(priced.tax)
            .total(priced.total)
            .taxes(Json(priced.taxes.clone()))
            .await?;
    }
    Invoice::query()
        .filter(Invoice::id.eq(invoice.id))
        .update()
        .subtotal(priced.subtotal)
        .tax(priced.tax)
        .total(priced.total)
        .taxes(Json(priced.taxes.clone()))
        .await?;
    Ok(())
}
