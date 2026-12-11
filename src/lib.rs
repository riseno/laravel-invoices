#![doc = include_str!("../README.md")]

mod config;
#[cfg(feature = "pdf")]
mod console;
mod error;
mod events;
#[cfg(feature = "pdf")]
mod http;
mod models;
mod numbering;
mod render;
mod service_provider;
pub mod testing;
#[cfg(feature = "ticketing")]
mod ticketing;

pub use config::InvoicesConfig;
#[cfg(feature = "pdf")]
pub use console::PdfCommand;
pub use error::{Error, InvoicesError};
pub use events::{InvoiceCredited, InvoiceIssued, InvoicePaid, InvoiceVoided};
#[cfg(feature = "pdf")]
pub use http::download;
pub use models::{
    BuyerKey, CreditNote, HasInvoices, IntoBuyer, IntoSeller, Invoice, InvoiceKind, InvoiceLine,
    InvoiceStatus, Line, LineTax, Number, Party, PendingInvoice, Tax, TaxRounding, TaxTotal,
};
pub use numbering::{Reset, Series};
#[cfg(feature = "pdf")]
pub use render::InvoiceMail;
pub use render::{Document, DocumentLine, DocumentTax, PartyLines};
pub use service_provider::InvoicesServiceProvider;

/// What most code needs: `use laravel_invoices::prelude::*;`, with laravel-currency's `Money`,
/// `Currency` and `Rounding` beside the package's own.
pub mod prelude {
    #[cfg(feature = "pdf")]
    pub use crate::InvoiceMail;
    pub use crate::{
        Error, HasInvoices, Invoice, InvoiceKind, InvoiceLine, InvoiceStatus, InvoicesError,
        InvoicesServiceProvider, Line, Party, Tax,
    };
    pub use laravel_currency::{Currency, Money, Rounding};
}
