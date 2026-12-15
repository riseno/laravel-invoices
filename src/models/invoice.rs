use std::fmt;

use laravel::db::{self, Json};
use laravel::model::{Changes, Draft, Hooks, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use laravel_currency::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::{Error, InvoiceLine, Party, PendingInvoice, TaxTotal};

/// What a document is: an invoice, or a credit note correcting one.
///
/// ```
/// use laravel_invoices::InvoiceKind;
///
/// assert_eq!(InvoiceKind::CreditNote.to_string(), "Credit note");
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InvoiceKind {
    /// An invoice, numbered in its series (`invoice` unless it names another).
    #[default]
    Invoice,
    /// A credit note: all or part of an issued invoice given back, numbered in `credit_note`.
    CreditNote,
}

impl InvoiceKind {
    /// The series documents of the kind are numbered in unless they name another.
    pub(crate) const fn series(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::CreditNote => "credit_note",
        }
    }
}

impl fmt::Display for InvoiceKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Invoice => "Invoice",
            Self::CreditNote => "Credit note",
        })
    }
}

/// Where an invoice is. A draft can be changed; once issued it has its number and never
/// changes, and only its status moves on, to paid or void.
///
/// ```
/// use laravel_invoices::InvoiceStatus;
///
/// assert_eq!(InvoiceStatus::Void.to_string(), "void");
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InvoiceStatus {
    /// Being written: no number yet, and it can change or be deleted.
    #[default]
    Draft,
    /// Numbered and sent, waiting to be paid.
    Issued,
    /// Paid, as [`Invoice::mark_paid`] recorded.
    Paid,
    /// Cancelled while unpaid, as [`Invoice::void`] recorded. It keeps its number.
    Void,
}

impl fmt::Display for InvoiceStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Draft => "draft",
            Self::Issued => "issued",
            Self::Paid => "paid",
            Self::Void => "void",
        })
    }
}

/// An invoice or a credit note: who sells and who buys, its lines, its dates and what it comes
/// to. [`Invoice::make`] starts one.
///
/// A draft has no number and can change. [`issue`](Self::issue) gives it the next number in its
/// series, works out its totals, and from then on it never changes: a write that would change
/// it, or a line of it, fails with [`Error::Issued`], and only its status moves on, through
/// [`mark_paid`](Self::mark_paid) and [`void`](Self::void). To correct one, [`credit`](Self::credit)
/// it.
///
/// `subtotal` is the lines' net, `tax` their taxes, and `total` both; `taxes` has each rate's
/// base and tax. `credited` is what its credit notes have given back. `seller` and `buyer` are
/// the details as they were when it was made.
///
/// ```no_run
/// use laravel_currency::Money;
/// use laravel_invoices::{Invoice, Line, Tax};
///
/// # async fn example(user: impl laravel_invoices::HasInvoices) -> laravel::Result<()> {
/// let invoice = Invoice::make()
///     .buyer(&user)
///     .line(Line::new("Consulting", Money::of("1200.00", "EUR")?).quantity(3).tax(Tax::new("VAT", "20")))
///     .issue()
///     .await?;
///
/// println!("{} for {}: {}", invoice.name(), invoice.buyer.name, invoice.total);
/// # Ok(()) }
/// ```
#[model(table = "invoices", hooks)]
#[non_exhaustive]
pub struct Invoice {
    pub id: i64,
    #[default]
    pub kind: InvoiceKind,
    #[default]
    pub status: InvoiceStatus,
    /// The series it's numbered in.
    pub series: String,
    /// Its number, such as `INV-2026-00001`, from when it's issued.
    pub number: Option<String>,
    /// Its place in its series' period, from when it's issued.
    pub sequence: Option<i64>,
    /// The counter its number was taken from.
    #[serde(skip)]
    pub counter_id: Option<i64>,
    /// The seller organization it's numbered for, if any.
    pub organization_id: Option<i64>,
    /// For a credit note, the invoice it corrects.
    pub credited_invoice_id: Option<i64>,
    pub seller: Party,
    pub buyer: Party,
    /// The table of the model it's made out to, if it is to one.
    pub buyer_type: Option<String>,
    /// That model's key.
    pub buyer_id: Option<i64>,
    /// The table of the record it was made for, as [`source`](PendingInvoice::source) named
    /// it, such as `shop_orders` or `ticketing_orders`, if it was.
    pub source_type: Option<String>,
    /// That record's key.
    pub source_id: Option<i64>,
    pub issue_date: Option<Date>,
    /// When the goods or services were supplied, if not on the issue date.
    pub supply_date: Option<Date>,
    pub due_date: Option<Date>,
    /// Days from issue to the due date, for a draft that doesn't name the date.
    pub due_days: Option<i64>,
    pub notes: Option<String>,
    pub payment_terms: Option<String>,
    /// The lines' net.
    #[embed]
    pub subtotal: Money,
    /// The lines' taxes.
    #[embed]
    pub tax: Money,
    /// What it comes to.
    #[embed]
    pub total: Money,
    /// What its credit notes have given back.
    #[embed]
    pub credited: Money,
    /// Each rate's base and tax.
    pub taxes: Json<Vec<TaxTotal>>,
    pub issued_at: Option<Timestamp>,
    pub paid_at: Option<Timestamp>,
    pub voided_at: Option<Timestamp>,
    /// The disk its PDF is kept on, once it is.
    #[serde(skip)]
    pub pdf_disk: Option<String>,
    /// The PDF's path on that disk.
    #[serde(skip)]
    pub pdf_path: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Invoice {
    /// Start an invoice: give it a buyer and lines, then [`issue`](PendingInvoice::issue) it,
    /// or [`save`](PendingInvoice::save) it as a draft. The seller is `INVOICES_SELLER_*` unless
    /// it names another.
    ///
    /// ```no_run
    /// use laravel_currency::Money;
    /// use laravel_invoices::{Invoice, Line, Party};
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let draft = Invoice::make()
    ///     .buyer(Party::new("Acme SARL").country("FR"))
    ///     .line(Line::new("Hosting", Money::of("20.00", "EUR")?))
    ///     .save()
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn make() -> PendingInvoice {
        PendingInvoice::default()
    }

    /// Its number, or for a draft, `Draft 12`: what messages and logs call it.
    ///
    /// ```no_run
    /// # fn example(invoice: laravel_invoices::Invoice) {
    /// println!("{} is {}", invoice.name(), invoice.status);
    /// # }
    /// ```
    #[must_use]
    pub fn name(&self) -> String {
        match &self.number {
            Some(number) => number.clone(),
            None => format!("Draft {}", self.id),
        }
    }

    /// The currency it's in.
    ///
    /// ```no_run
    /// # fn example(invoice: laravel_invoices::Invoice) {
    /// assert_eq!(invoice.currency(), invoice.total.currency);
    /// # }
    /// ```
    #[must_use]
    pub const fn currency(&self) -> Currency {
        self.total.currency
    }

    /// Whether it's a draft, which can still change.
    ///
    /// ```no_run
    /// # fn example(invoice: laravel_invoices::Invoice) {
    /// if invoice.is_draft() { /* .. */ }
    /// # }
    /// ```
    #[must_use]
    pub fn is_draft(&self) -> bool {
        self.status == InvoiceStatus::Draft
    }

    /// What's left to credit: its total less what its credit notes gave back.
    ///
    /// ```no_run
    /// # fn example(invoice: laravel_invoices::Invoice) -> Result<(), laravel_currency::Error> {
    /// println!("{} left to credit", invoice.creditable()?);
    /// # Ok(()) }
    /// ```
    pub fn creditable(&self) -> Result<Money, laravel_currency::Error> {
        self.total.subtract(self.credited)
    }

    /// Its lines, in the order they were added, as the invoice numbers them from 1: a query.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// for line in invoice.lines().get().await? {
    ///     println!("{} × {} at {}", line.quantity, line.description, line.unit_price);
    /// }
    /// # Ok(()) }
    /// ```
    pub fn lines(&self) -> laravel::db::Builder<InvoiceLine> {
        InvoiceLine::query()
            .filter(InvoiceLine::invoice_id.eq(self.id))
            .order_by(InvoiceLine::id)
    }

    /// For a credit note, the invoice it corrects.
    ///
    /// ```no_run
    /// # async fn example(credit_note: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// if let Some(invoice) = credit_note.credited_invoice().await? {
    ///     println!("{} corrects {}", credit_note.name(), invoice.name());
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn credited_invoice(&self) -> laravel::Result<Option<Self>> {
        match self.credited_invoice_id {
            Some(id) => Self::find(id).await,
            None => Ok(None),
        }
    }

    /// The credit notes that correct it, oldest first: a query.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// for credit_note in invoice.credit_notes().get().await? {
    ///     println!("{}: {}", credit_note.name(), credit_note.total);
    /// }
    /// # Ok(()) }
    /// ```
    pub fn credit_notes(&self) -> laravel::db::Builder<Self> {
        Self::query()
            .filter(Self::credited_invoice_id.eq(self.id))
            .order_by(Self::id)
    }

    /// The invoice or credit note made for the record `id` of `table`, as
    /// [`source`](PendingInvoice::source) named it, if one was: an order's invoice, to credit
    /// its refund.
    ///
    /// ```no_run
    /// # async fn example(order_id: i64) -> laravel::Result<()> {
    /// if let Some(invoice) = laravel_invoices::Invoice::of_source("shop_orders", order_id).await? {
    ///     println!("order {order_id} is {}", invoice.name());
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn of_source(table: &str, id: i64) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::source_type.eq(table) & Self::source_id.eq(id))
            .first()
            .await
    }

    /// The invoice `id` as its row is now, its lock taken first: a write that checks it waits
    /// for an issue in flight on another server, and inside a transaction holds it to the end.
    /// The update changes nothing, and MySQL counts no row for it.
    pub(crate) async fn locked(id: i64) -> laravel::Result<Self> {
        db::table("invoices")
            .filter(db::col("id").eq(id))
            .update(db::values! { status: db::col("status") })
            .await?;
        Self::find_or_fail(id).await
    }

    /// The error for a change to an issued invoice.
    pub(crate) fn issued(&self) -> Error {
        Error::Issued {
            invoice: self.name(),
        }
    }

    /// The error for a step it can't take from where it is: `message` in plain words, and
    /// `hint`, what to do in code.
    pub(crate) fn refuse(&self, action: &'static str, message: &str, hint: &str) -> Error {
        Error::NotAllowed {
            invoice: self.name(),
            action,
            message: message.to_owned(),
            hint: hint.to_owned(),
        }
    }
}

impl Hooks for Invoice {
    async fn creating(invoice: &mut Draft<Self>) -> laravel::Result<()> {
        let issued = invoice
            .get(Self::status)
            .is_some_and(|status| *status != InvoiceStatus::Draft)
            || invoice.get(Self::number).is_some_and(Option::is_some)
            || invoice.get(Self::sequence).is_some_and(Option::is_some);
        if issued {
            return Err(Error::NotAllowed {
                invoice: "An invoice".into(),
                action: "created issued",
                message: "an invoice is made as a draft".into(),
                hint: "make one with Invoice::make(), and issue() gives it its number".into(),
            }
            .into());
        }
        Ok(())
    }

    // Each write checks the row as it is now, not as this copy of it was loaded: a draft loaded
    // before another request issued it is that issued invoice...
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        let row = Self::locked(self.id).await?;
        if !row.is_draft() {
            return Err(row.issued().into());
        }
        let issuing = changes.has(Self::status)
            || changes.has(Self::number)
            || changes.has(Self::sequence)
            || changes.has(Self::counter_id)
            || changes.has(Self::issued_at)
            || changes.has(Self::kind);
        if issuing {
            return Err(self
                .refuse(
                    "changed that way",
                    "its status and number change only as it's issued, paid or voided",
                    "issue(), mark_paid() and void() set them",
                )
                .into());
        }
        Ok(())
    }

    async fn deleting(&self) -> laravel::Result<()> {
        let row = Self::locked(self.id).await?;
        if row.is_draft() {
            Ok(())
        } else {
            Err(row.issued().into())
        }
    }
}
