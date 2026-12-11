//! Helpers for an application's tests: what was issued, read back from the database, so a test
//! asserts on the invoices its code issued, on any instance, after they committed.
//!
//! ```no_run
//! use laravel_currency::Money;
//! use laravel_invoices::testing;
//!
//! # async fn example() -> laravel::Result<()> {
//! // after the code under test checked out...
//! testing::assert_issued(|invoice| invoice.total == Money::of("120.00", "EUR").unwrap()).await;
//! testing::assert_issued_times(1).await;
//! # Ok(()) }
//! ```

use crate::{Invoice, InvoiceStatus};

/// Every issued invoice and credit note, paid and void ones too, in the order they were issued.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// let issued = laravel_invoices::testing::issued().await?;
/// # Ok(()) }
/// ```
pub async fn issued() -> laravel::Result<Vec<Invoice>> {
    Invoice::query()
        .filter(!Invoice::status.eq(InvoiceStatus::Draft))
        .order_by(Invoice::issued_at)
        .order_by(Invoice::id)
        .get()
        .await
}

/// Assert that an issued invoice or credit note matches `predicate`, such as its total.
///
/// # Panics
///
/// When none does, listing what was issued.
///
/// ```no_run
/// use laravel_currency::Money;
/// use laravel_invoices::InvoiceKind;
///
/// # async fn example() {
/// laravel_invoices::testing::assert_issued(|invoice| {
///     invoice.kind == InvoiceKind::CreditNote && invoice.total == Money::of("10.00", "EUR").unwrap()
/// })
/// .await;
/// # }
/// ```
pub async fn assert_issued(predicate: impl Fn(&Invoice) -> bool) {
    let issued = load().await;
    assert!(
        issued.iter().any(predicate),
        "no issued invoice matched; issued: {}",
        list(&issued)
    );
}

/// Assert that `count` invoices and credit notes were issued.
///
/// # Panics
///
/// When another number was, listing them.
///
/// ```no_run
/// # async fn example() {
/// laravel_invoices::testing::assert_issued_times(2).await;
/// # }
/// ```
pub async fn assert_issued_times(count: usize) {
    let issued = load().await;
    assert_eq!(issued.len(), count, "issued: {}", list(&issued));
}

/// Assert that nothing was issued.
///
/// # Panics
///
/// When something was, listing it.
///
/// ```no_run
/// # async fn example() {
/// laravel_invoices::testing::assert_nothing_issued().await;
/// # }
/// ```
pub async fn assert_nothing_issued() {
    assert_issued_times(0).await;
}

async fn load() -> Vec<Invoice> {
    issued().await.expect("the issued invoices could be read")
}

fn list(issued: &[Invoice]) -> String {
    if issued.is_empty() {
        return "none".to_owned();
    }
    issued
        .iter()
        .map(|invoice| {
            format!(
                "{} ({}, {}, {})",
                invoice.name(),
                invoice.kind,
                invoice.status,
                invoice.total
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}
