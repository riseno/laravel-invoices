use laravel::console::{Console, clap};

use crate::{Invoice, InvoiceStatus};

/// `invoices:pdf`: render and keep the PDF of every issued invoice and credit note that has
/// none, such as those issued while the disk was down. Kept PDFs are never rendered again.
///
/// ```no_run
/// use laravel::console::clap::Parser;
///
/// let command = laravel_invoices::PdfCommand::parse_from(["invoices:pdf"]);
/// ```
#[derive(Debug, clap::Parser)]
#[command(name = "invoices:pdf")]
pub struct PdfCommand;

#[laravel::console::command]
impl PdfCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let missing = Invoice::query()
            .filter(!Invoice::status.eq(InvoiceStatus::Draft) & Invoice::pdf_path.is_null())
            .order_by(Invoice::id)
            .get()
            .await?;
        let mut failed = 0;
        for invoice in &missing {
            if let Err(error) = crate::render::store(invoice.id).await {
                failed += 1;
                console.error(format!("{}: {error}", invoice.name()));
            }
        }
        let stored = missing.len() - failed;
        if failed > 0 {
            return Err(laravel::Error::msg(format!(
                "kept {stored} PDFs, and {failed} failed: run invoices:pdf again once the disk, the template or the fonts are fixed"
            )));
        }
        console.success(format!("Kept {stored} PDFs."));
        Ok(())
    }
}
