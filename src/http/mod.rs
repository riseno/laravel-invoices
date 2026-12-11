use laravel::http::{Download, Request};

use crate::Invoice;

/// `GET /invoices/{invoice}/download`, or `INVOICES_DOWNLOAD_PATH`: the invoice's PDF, for a
/// signed link, such as one in an email. Link to it with Laravel's signed URLs:
///
/// ```no_run
/// use laravel::prelude::*;
/// use laravel::url;
///
/// # fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
/// let link = url::temporary_signed_route(laravel_invoices::download, 7.days(), &invoice)?;
/// # Ok(()) }
/// ```
///
/// A link without a valid signature, or past its time, gets a `403`: the handler checks it
/// itself, wherever it's routed, as invoice ids are a count anyone can guess. With
/// `INVOICES_DOWNLOAD_ROUTE=false` the package doesn't route it, and an application may route it
/// itself; a link with query parameters added after signing, such as an email service's
/// `utm_source`, isn't one it signed. For a page of your own that checks who's signed in, return
/// [`Invoice::download`] from your handler instead.
pub async fn download(invoice: Invoice, request: Request) -> laravel::Result<Download> {
    laravel::abort_unless(request.has_valid_signature(), 403)?;
    invoice.download().await
}
