use laravel::mail::{Attachment, Mailable, Message};
use laravel::view::{data, view};

use super::Document;
use crate::Invoice;

/// An email with an invoice's PDF attached, from the `invoices::mail` view, which gets the
/// [`Document`] as `invoice`. The PDF is attached from its disk when the email is sent, so a
/// queued email carries only its path. Send it with Laravel's mailer, to whom you choose:
///
/// ```no_run
/// use laravel::mail;
/// use laravel_invoices::InvoiceMail;
///
/// # async fn example(invoice: laravel_invoices::Invoice, user: laravel::mail::Address) -> laravel::Result<()> {
/// mail::to(user).queue(InvoiceMail::new(&invoice).await?).await?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct InvoiceMail {
    /// What the email shows.
    pub invoice: Document,
    /// The PDF.
    pub pdf: Attachment,
}

impl InvoiceMail {
    /// The email for an issued `invoice`, whose PDF is kept first if it isn't yet.
    ///
    /// ```no_run
    /// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// let email = laravel_invoices::InvoiceMail::new(&invoice).await?;
    /// # Ok(()) }
    /// ```
    pub async fn new(invoice: &Invoice) -> laravel::Result<Self> {
        let (disk, path) = super::store(invoice.id).await?;
        Ok(Self {
            invoice: invoice.document().await?,
            pdf: Attachment::from_storage_disk(disk, path)
                .name(invoice.filename())
                .content_type("application/pdf"),
        })
    }
}

impl Mailable for InvoiceMail {
    fn build(&self) -> laravel::Result<Message> {
        // A header is one line, whatever a seller's name holds...
        let subject = format!(
            "{} {} from {}",
            self.invoice.title, self.invoice.number, self.invoice.seller.name
        );
        Ok(Message::new()
            .subject(subject.split_whitespace().collect::<Vec<_>>().join(" "))
            .view(view("invoices::mail", data! { invoice => self.invoice }))
            .attach(self.pdf.clone()))
    }
}
