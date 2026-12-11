use laravel::http::Download;

use crate::Invoice;

/// `GET /invoices/{invoice}/download`, or `INVOICES_DOWNLOAD_PATH`: the invoice's PDF, for a
/// signed link, which the route checks, such as one in an email. Link to it with Laravel's signed
/// URLs:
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
/// A link without a valid signature, or past its time, gets a `403`. With
/// `INVOICES_DOWNLOAD_ROUTE=false` the package doesn't route it, and an application may route it
/// itself, behind `ValidateSignature`. For a page of your own that checks who's signed in,
/// return [`Invoice::download`] from your handler instead.
pub async fn download(invoice: Invoice) -> laravel::Result<Download> {
    invoice.download().await
}
