//! What an invoice looks like: the [`Document`] both templates read, the HTML view, the PDF,
//! and the PDF kept on a disk once an invoice is issued.

#[cfg(feature = "pdf")]
mod mail;
#[cfg(feature = "pdf")]
mod pdf;

#[cfg(feature = "pdf")]
use laravel::http::Download;
use laravel::time::civil::Date;
use laravel::view::{data, view};
use laravel_currency::Money;
use serde::Serialize;

use crate::config::InvoicesConfig;
use crate::{Invoice, InvoiceLine, Party};

#[cfg(feature = "pdf")]
pub use mail::InvoiceMail;

/// What an invoice's templates show, every amount and date already written out in
/// `INVOICES_LOCALE`: the `invoices::invoice` view gets it as `invoice`, and the PDF template
/// reads it from `invoice.json`. Override either template to show it your way; `docs/api.md`
/// lists its fields.
///
/// ```no_run
/// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
/// let document = invoice.document().await?;
/// println!("{} {}: {}", document.title, document.number, document.total);
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Document {
    /// `Invoice` or `Credit note`.
    pub title: String,
    /// Its number, or `Draft 12`.
    pub number: String,
    /// Whether it's a draft, which the templates mark as one.
    pub draft: bool,
    pub status: String,
    pub issue_date: Option<String>,
    pub supply_date: Option<String>,
    pub due_date: Option<String>,
    /// For a credit note, the number of the invoice it corrects.
    pub credits: Option<String>,
    pub seller: PartyLines,
    pub buyer: PartyLines,
    pub lines: Vec<DocumentLine>,
    /// One for each rate.
    pub taxes: Vec<DocumentTax>,
    pub subtotal: String,
    pub tax: String,
    pub total: String,
    pub currency: String,
    pub notes: Option<String>,
    pub payment_terms: Option<String>,
}

/// A seller or buyer as the templates show them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PartyLines {
    pub name: String,
    /// The street lines, the postcode and city, and the country.
    pub address: Vec<String>,
    pub tax_id: Option<String>,
    pub email: Option<String>,
}

/// A line as the templates show it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DocumentLine {
    /// From 1.
    pub number: usize,
    pub description: String,
    pub quantity: String,
    pub unit: Option<String>,
    pub unit_price: String,
    /// `-10%`, or the amount off, when there's a discount.
    pub discount: Option<String>,
    /// The line's amount: net, or with its taxes when its price includes them.
    pub amount: String,
    /// Its taxes' labels, such as `VAT 20%`.
    pub taxes: Vec<String>,
}

/// One rate's tax as the templates show it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DocumentTax {
    /// `VAT 20%`, and `(included)` for a tax in the prices.
    pub label: String,
    pub base: String,
    pub amount: String,
}

impl Invoice {
    /// What its templates show. A draft's totals are as its lines are now.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let document = invoice.document().await?;
    /// # Ok(()) }
    /// ```
    pub async fn document(&self) -> laravel::Result<Document> {
        let config = InvoicesConfig::current();
        let (lines, priced) = self.priced(&config).await?;
        let money = |money: Money| money.format_locale(&config.locale);
        let date = |date: Option<Date>| date.map(|date| date.strftime("%-d %B %Y").to_string());
        let credits = self.credited_invoice().await?.map(|invoice| invoice.name());
        let (subtotal, tax, total, taxes) = if self.is_draft() {
            (priced.subtotal, priced.tax, priced.total, priced.taxes)
        } else {
            (self.subtotal, self.tax, self.total, self.taxes.0.clone())
        };
        Ok(Document {
            title: self.kind.to_string(),
            number: self.name(),
            draft: self.is_draft(),
            status: self.status.to_string(),
            issue_date: date(self.issue_date),
            supply_date: date(
                self.supply_date
                    .filter(|supplied| Some(*supplied) != self.issue_date),
            ),
            due_date: date(self.due_date),
            credits,
            seller: party(&self.seller),
            buyer: party(&self.buyer),
            lines: lines
                .iter()
                .enumerate()
                .map(|(at, line)| document_line(at + 1, line, &money))
                .collect(),
            taxes: taxes
                .iter()
                .map(|tax| DocumentTax {
                    label: if tax.inclusive {
                        format!("{} (included)", tax.label())
                    } else {
                        tax.label()
                    },
                    base: money(tax.base),
                    amount: money(tax.amount),
                })
                .collect(),
            subtotal: money(subtotal),
            tax: money(tax),
            total: money(total),
            currency: self.currency().code().to_owned(),
            notes: self.notes.clone(),
            payment_terms: self.payment_terms.clone(),
        })
    }

    /// The invoice as HTML, from the `invoices::invoice` view. Override it at
    /// `resources/views/vendor/invoices/invoice.html`; it gets the [`Document`] as `invoice`.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let html = invoice.html().await?;
    /// # Ok(()) }
    /// ```
    pub async fn html(&self) -> laravel::Result<String> {
        let document = self.document().await?;
        Ok(view("invoices::invoice", data! { invoice => document })
            .render()?
            .into_string())
    }

    /// The invoice as a PDF. An issued invoice's is the one kept on `INVOICES_DISK` when it was
    /// issued, so it never changes; one that wasn't kept, such as after a crash, is rendered and
    /// kept now. A draft's is rendered each time, marked as a draft.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let pdf: Vec<u8> = invoice.pdf().await?;
    /// # Ok(()) }
    /// ```
    #[cfg(feature = "pdf")]
    pub async fn pdf(&self) -> laravel::Result<Vec<u8>> {
        if self.is_draft() {
            return pdf::render(&self.document().await?, self).await;
        }
        let (disk, path) = store(self.id).await?;
        Ok(laravel::storage::disk(&disk)?.get(&path).await?.to_vec())
    }

    /// The PDF as a download named after the invoice, `INV-2026-00001.pdf`, for a route of your
    /// own that has checked the user may see it, as Cashier's `downloadInvoice` is.
    ///
    /// ```no_run
    /// use laravel::http::Download;
    /// use laravel::prelude::*;
    /// use laravel_invoices::{HasInvoices, Invoice};
    ///
    /// # #[laravel::model::model] pub struct User { pub id: i64, pub name: String }
    /// # impl HasInvoices for User {}
    /// pub async fn download(Authenticated(user): Authenticated<User>, invoice: Invoice) -> laravel::Result<Download> {
    ///     laravel::abort_unless(invoice.buyer_id == Some(user.id), 404)?;
    ///     invoice.download().await
    /// }
    /// ```
    #[cfg(feature = "pdf")]
    pub async fn download(&self) -> laravel::Result<Download> {
        Ok(Download::new(self.filename(), self.pdf().await?))
    }

    /// `INV-2026-00001.pdf`: the number, kept to letters, digits, `-` and `_`.
    #[cfg(feature = "pdf")]
    #[must_use]
    pub(crate) fn filename(&self) -> String {
        format!("{}.pdf", safe(&self.name()))
    }
}

/// `text` kept to what a file name can hold anywhere.
#[cfg(feature = "pdf")]
fn safe(text: &str) -> String {
    text.chars()
        .map(|char| {
            if char.is_ascii_alphanumeric() || char == '-' || char == '_' {
                char
            } else {
                '-'
            }
        })
        .collect()
}

fn party(party: &Party) -> PartyLines {
    let mut address = party.address.clone();
    address.extend(party.locality());
    address.extend(party.country.clone());
    PartyLines {
        name: party.name.clone(),
        address,
        tax_id: party.tax_id.clone(),
        email: party.email.clone(),
    }
}

fn document_line(
    number: usize,
    line: &InvoiceLine,
    money: &impl Fn(Money) -> String,
) -> DocumentLine {
    let discount = match &line.discount_percent {
        Some(percent) => Some(format!("-{percent}%")),
        None if line.discount.is_zero() => None,
        None => Some(money(line.discount.negate())),
    };
    DocumentLine {
        number,
        description: line.description.clone(),
        quantity: line.quantity.clone(),
        unit: line.unit.clone(),
        unit_price: money(line.unit_price),
        discount,
        amount: money(line.amount),
        taxes: line.taxes.iter().map(|tax| tax.tax().label()).collect(),
    }
}

/// Keep the PDF of the issued invoice `id` on `INVOICES_DISK`, once: rendered and written the
/// first time, and read from there after. Two servers storing it at once write the same file,
/// and the first to record it wins. Returns the disk and the path.
#[cfg(feature = "pdf")]
pub(crate) async fn store(id: i64) -> laravel::Result<(String, String)> {
    let invoice = Invoice::find_or_fail(id).await?;
    if let (Some(disk), Some(path)) = (&invoice.pdf_disk, &invoice.pdf_path) {
        return Ok((disk.clone(), path.clone()));
    }
    if invoice.is_draft() {
        return Err(invoice
            .refuse("stored", "a draft's PDF isn't kept: issue() it first")
            .into());
    }
    let config = InvoicesConfig::current();
    let disk = config
        .disk
        .clone()
        .unwrap_or_else(|| laravel::config().filesystems.default.clone());
    let mut path = config.path.trim_matches('/').to_owned();
    if let Some(organization) = invoice.organization_id {
        path.push_str(&format!("/{organization}"));
    }
    let path = format!("{path}/{}", invoice.filename());
    let storage = laravel::storage::disk(&disk)?;
    // A file already there was written by another server, or before a crash, for this same
    // issued invoice: numbers are never reused once committed...
    if !storage.exists(&path).await? {
        let pdf = pdf::render(&invoice.document().await?, &invoice).await?;
        storage.put(&path, pdf).await?;
    }
    let recorded = Invoice::query()
        .filter(Invoice::id.eq(id) & Invoice::pdf_path.is_null())
        .update()
        .pdf_disk(disk.clone())
        .pdf_path(path.clone())
        .await?;
    if recorded == 0 {
        let invoice = Invoice::find_or_fail(id).await?;
        if let (Some(disk), Some(path)) = (invoice.pdf_disk, invoice.pdf_path) {
            return Ok((disk, path));
        }
    }
    Ok((disk, path))
}
