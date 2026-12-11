//! The steps an invoice takes: issued, then paid or void. Each is one conditional update of the
//! invoice's row, which only a row in the status it moves from matches, so two servers taking
//! the same step at once take it once.

use laravel::db;
use laravel::time::{Timestamp, ToSpan};
use laravel_currency::Money;

use crate::config::InvoicesConfig;
use crate::models::builder::{derive, price, write};
use crate::numbering::{self, Numbering};
use crate::{
    Error, Invoice, InvoiceIssued, InvoiceKind, InvoicePaid, InvoiceStatus, InvoiceVoided,
};

/// How many times a transaction that met a deadlock is tried.
pub(crate) const ATTEMPTS: u32 = 5;

impl Invoice {
    /// Issue a draft: it gets the next number in its series, for its seller organization, and
    /// its issue date; its totals are worked out once more, and from then on it never changes.
    /// [`InvoiceIssued`] is dispatched once the transaction commits, and the PDF is rendered and
    /// stored on `INVOICES_DISK`.
    ///
    /// The number is the database's: the series' counter row is taken by a conditional update
    /// inside this transaction, so servers issuing at once in one series take turns, and a
    /// transaction that rolls back gives its number back. Numbers have no gaps and no repeats.
    ///
    /// With the `pdf` feature its PDF is rendered first, before it takes a number, so an invoice
    /// whose PDF can't be made, such as for a name no font has, is never issued: it fails with
    /// [`Error::Render`] and stays a draft.
    ///
    /// It fails with [`Error::Incomplete`] for a draft without lines, a buyer or a seller,
    /// [`Error::AlreadyIssued`] for one another server has issued, and [`Error::NotAllowed`] for
    /// a draft credit note, which [`credit`](Self::credit) issues.
    ///
    /// ```no_run
    /// # async fn example(draft: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let invoice = draft.issue().await?;
    /// println!("Issued {} on {:?}", invoice.name(), invoice.issue_date);
    /// # Ok(()) }
    /// ```
    pub async fn issue(&self) -> laravel::Result<Self> {
        let id = self.id;
        numbering::prepare(&self.series, self.organization_id).await?;
        let invoice = db::transaction_with_attempts(ATTEMPTS, async |_| {
            issue(id, InvoiceKind::Invoice).await
        })
        .await?;
        after_issue(&invoice).await?;
        Ok(invoice)
    }

    /// Record that it's paid, now: an issued invoice becomes `paid`, and [`InvoicePaid`] is
    /// dispatched. A credit note may be marked paid too, when its money has gone back.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let invoice = invoice.mark_paid().await?;
    /// # Ok(()) }
    /// ```
    pub async fn mark_paid(&self) -> laravel::Result<Self> {
        let moved = Self::query()
            .filter(Self::id.eq(self.id) & Self::status.eq(InvoiceStatus::Issued))
            .update()
            .status(InvoiceStatus::Paid)
            .paid_at(laravel::now().timestamp())
            .await?;
        let invoice = self.moved(moved, "marked paid").await?;
        InvoicePaid {
            invoice: invoice.clone(),
        }
        .dispatch()
        .await?;
        Ok(invoice)
    }

    /// Cancel an issued invoice that's unpaid and has no credit notes, when `INVOICES_ALLOW_VOID`
    /// is `true`: it becomes `void`, keeps its number, so the series has no gap, and
    /// [`InvoiceVoided`] is dispatched.
    ///
    /// Voiding is off by default, as some countries, France and Germany for example, correct an
    /// issued invoice only with a credit note: [`credit`](Self::credit) it instead. While it's
    /// off, `void()` fails with [`Error::NotAllowed`], which says so.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let invoice = invoice.void().await?;     // with INVOICES_ALLOW_VOID=true
    /// # Ok(()) }
    /// ```
    pub async fn void(&self) -> laravel::Result<Self> {
        if !InvoicesConfig::current().allow_void {
            return Err(self
                .refuse(
                    "voided",
                    "voiding is off, so correct it with a credit note",
                    "issue one with invoice.credit() instead, as some countries, France and Germany for example, require; where the law lets you void an invoice, set INVOICES_ALLOW_VOID=true",
                )
                .into());
        }
        let moved = Self::query()
            .filter(
                Self::id.eq(self.id)
                    & Self::status.eq(InvoiceStatus::Issued)
                    & Self::kind.eq(InvoiceKind::Invoice)
                    & Self::credited.amount.eq(0),
            )
            .update()
            .status(InvoiceStatus::Void)
            .voided_at(laravel::now().timestamp())
            .await?;
        let invoice = self.moved(moved, "voided").await?;
        InvoiceVoided {
            invoice: invoice.clone(),
        }
        .dispatch()
        .await?;
        Ok(invoice)
    }

    /// The invoice as it is after a step's conditional update, which moved `moved` rows: one,
    /// or none when it wasn't in the status the step moves from: done already, or not allowed.
    async fn moved(&self, moved: u64, action: &'static str) -> laravel::Result<Self> {
        let invoice = Self::find_or_fail(self.id).await?;
        if moved == 1 {
            return Ok(invoice);
        }
        let refuse = |message: &str, hint: &str| invoice.refuse(action, message, hint);
        let voiding = action == "voided";
        Err(match (invoice.status, invoice.kind) {
            (InvoiceStatus::Paid, _) if !voiding => Error::AlreadyPaid {
                invoice: invoice.name(),
            },
            (InvoiceStatus::Void, _) if voiding => Error::AlreadyVoided {
                invoice: invoice.name(),
            },
            (InvoiceStatus::Draft, _) => refuse("it's a draft", "issue() it first, or delete it"),
            (InvoiceStatus::Paid, _) => refuse(
                "it's paid",
                "give the money back with invoice.credit() instead",
            ),
            (InvoiceStatus::Issued, InvoiceKind::CreditNote) => refuse(
                "a credit note stands once issued",
                "issue an invoice for what it gave back too much",
            ),
            (InvoiceStatus::Issued, _) => refuse(
                "it has credit notes",
                "credit what's left of it with invoice.credit() instead",
            ),
            (status, _) => refuse(&format!("it's {status}"), ""),
        }
        .into())
    }
}

/// Issue the draft `id`, a document of `kind`, in the caller's transaction.
pub(crate) async fn issue(id: i64, kind: InvoiceKind) -> laravel::Result<Invoice> {
    let now = laravel::now();
    // The guarded transition first: it takes the invoice's row, so a second server issuing the
    // same draft waits, then matches nothing...
    let moved = Invoice::query()
        .filter(Invoice::id.eq(id) & Invoice::status.eq(InvoiceStatus::Draft))
        .update()
        .status(InvoiceStatus::Issued)
        .issued_at(now.timestamp())
        .await?;
    let invoice = Invoice::find_or_fail(id).await?;
    if moved == 0 {
        return Err(Error::AlreadyIssued {
            invoice: invoice.name(),
        }
        .into());
    }
    // A credit note counts against its invoice, which only invoice.credit() does...
    if invoice.kind != kind {
        return Err(invoice
            .refuse(
                "issued",
                "it's a credit note, which is issued with the invoice it corrects",
                "invoice.credit() issues it, and counts it against its invoice",
            )
            .into());
    }
    let incomplete = |message: &str, hint: &str| Error::Incomplete {
        invoice: format!("Draft {id}"),
        message: message.to_owned(),
        hint: hint.to_owned(),
    };
    let lines = invoice.lines().get().await?;
    if lines.is_empty() {
        return Err(incomplete(
            "it has no lines",
            "add one with invoice.add_line(Line::new(..))",
        )
        .into());
    }
    if invoice.buyer.name.trim().is_empty() {
        return Err(incomplete(
            "it has no buyer",
            "give one with .buyer(&user) or .buyer(Party::new(..))",
        )
        .into());
    }
    if invoice.seller.name.trim().is_empty() {
        return Err(incomplete(
            "it has no seller",
            "set INVOICES_SELLER_NAME and the other INVOICES_SELLER_* settings, or give one with .seller(..)",
        )
        .into());
    }

    let config = InvoicesConfig::current();
    let lines = derive(lines, config.rounding)?;
    let priced = price(&invoice, &lines, &config)?;
    write(&invoice, &lines, &priced).await?;

    let numbering = laravel::resolve::<Numbering>().await?;
    let series = numbering.get(&invoice.series)?;
    let today = now.with_time_zone(config.timezone()?).date();
    // Its PDF before its number, so one that can't be made takes none...
    #[cfg(feature = "pdf")]
    crate::render::check(id, series.format(today, 0), today).await?;
    // The number last, so the series' counter is held for as short a time as can be...
    let taken = numbering::take(&invoice.series, series, invoice.organization_id, today).await?;
    let due_date = match (invoice.due_date, invoice.kind) {
        (Some(date), _) => Some(date),
        (None, InvoiceKind::CreditNote) => None,
        (None, InvoiceKind::Invoice) => {
            let days = invoice.due_days.unwrap_or(config.due_days);
            let due = u16::try_from(days)
                .ok()
                .and_then(|days| taken.date.checked_add(i64::from(days).days()).ok());
            Some(due.ok_or_else(|| {
                incomplete(
                    &format!("it's due {days} days after it's issued, past any calendar"),
                    "give due_in(..) from 0 to 65535 days",
                )
            })?)
        }
    };
    // What the package alone records, as a draft's row may say otherwise...
    Invoice::query()
        .filter(Invoice::id.eq(id))
        .update()
        .number(taken.number)
        .sequence(taken.sequence)
        .counter_id(taken.counter)
        .issue_date(taken.date)
        .due_date(due_date)
        .credited(Money::zero(invoice.currency()).map_err(Error::from)?)
        .credited_invoice_id(
            invoice
                .credited_invoice_id
                .filter(|_| kind == InvoiceKind::CreditNote),
        )
        .paid_at(None::<Timestamp>)
        .voided_at(None::<Timestamp>)
        .pdf_disk(None::<String>)
        .pdf_path(None::<String>)
        .await?;

    let invoice = Invoice::find_or_fail(id).await?;
    InvoiceIssued {
        invoice: invoice.clone(),
    }
    .dispatch()
    .await?;
    Ok(invoice)
}

/// Once the issue has committed, render the invoice's PDF and keep it, when the `pdf` feature
/// is on. A failure is logged and left for the first download, mail or `invoices:pdf` to
/// render it again: the invoice is issued either way.
pub(crate) async fn after_issue(invoice: &Invoice) -> laravel::Result<()> {
    #[cfg(feature = "pdf")]
    {
        let id = invoice.id;
        db::after_commit(async move || {
            if let Err(error) = crate::render::store(id).await {
                tracing::warn!(
                    invoice = id,
                    "the issued invoice's PDF wasn't stored: {error}"
                );
            }
            Ok(())
        })
        .await?;
    }
    #[cfg(not(feature = "pdf"))]
    let _ = invoice;
    Ok(())
}
