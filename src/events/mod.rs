//! What the package dispatches. Each is dispatched inside the transaction that made it so, and
//! its listeners run once that commits, never for one that rolled back.

use laravel::event::Event;

use crate::Invoice;

/// An invoice or a credit note was issued: it has its number and its totals.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_invoices::InvoiceIssued;
///
/// #[listener]
/// pub async fn send_invoice(event: Event<InvoiceIssued>) -> laravel::Result<()> {
///     println!("{} comes to {}", event.invoice.name(), event.invoice.total);
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug, Event)]
#[non_exhaustive]
pub struct InvoiceIssued {
    pub invoice: Invoice,
}

/// An issued invoice was marked paid.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_invoices::InvoicePaid;
///
/// #[listener]
/// pub async fn thank_the_buyer(event: Event<InvoicePaid>) -> laravel::Result<()> {
///     println!("{} was paid at {:?}", event.invoice.name(), event.invoice.paid_at);
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug, Event)]
#[non_exhaustive]
pub struct InvoicePaid {
    pub invoice: Invoice,
}

/// An issued invoice was voided.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_invoices::InvoiceVoided;
///
/// #[listener]
/// pub async fn log_void(event: Event<InvoiceVoided>) -> laravel::Result<()> {
///     println!("{} is void", event.invoice.name());
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug, Event)]
#[non_exhaustive]
pub struct InvoiceVoided {
    pub invoice: Invoice,
}

/// A credit note was issued for an invoice: `invoice` is the invoice as it is after it, with its
/// `credited` grown by the credit note's total.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_invoices::InvoiceCredited;
///
/// #[listener]
/// pub async fn refund(event: Event<InvoiceCredited>) -> laravel::Result<()> {
///     println!("{} gives back {} of {}", event.credit_note.name(), event.credit_note.total, event.invoice.name());
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug, Event)]
#[non_exhaustive]
pub struct InvoiceCredited {
    pub invoice: Invoice,
    pub credit_note: Invoice,
}
