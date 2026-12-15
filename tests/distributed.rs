//! Races between servers: several `Application`s in one process, each with its own pool and
//! clock, sharing one database and nothing else.

mod common;

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;

use common::{Cluster, cluster, eur, vat};
use laravel::db;
use laravel_invoices::prelude::*;
use laravel_invoices::testing;

/// Every result of `work`, run once for each of `n` requests, spread over the cluster's
/// servers, all at once.
async fn race<T: Send + 'static>(
    cluster: &Cluster,
    n: usize,
    work: impl Fn(usize) -> Pin<Box<dyn Future<Output = T> + Send>>,
) -> Vec<T> {
    let tasks: Vec<_> = (0..n)
        .map(|i| {
            let app = cluster.apps[i % cluster.apps.len()].clone();
            let job = work(i);
            tokio::spawn(async move { app.scope(async || job.await).await })
        })
        .collect();
    let mut results = Vec::with_capacity(n);
    for task in tasks {
        results.push(task.await.expect("a request panicked"));
    }
    results
}

fn order(i: usize) -> laravel_invoices::PendingInvoice {
    Invoice::make()
        .buyer(Party::new(format!("Customer {i}")))
        .line(Line::new("Ticket", eur("49.00")).quantity(2).tax(vat("20")))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_servers_issuing_at_once_in_one_series_take_every_number_once() {
    let cluster = cluster(10).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    // 200 checkouts on ten servers at once; every seventh fails after its invoice was issued,
    // and its transaction rolls back with the number it took...
    let results = race(&cluster, 200, |i| {
        Box::pin(async move {
            if i % 7 == 3 {
                let failed = db::transaction(async |_| {
                    order(i).issue().await?;
                    Err::<(), _>(laravel::Error::msg("the payment failed"))
                })
                .await;
                assert!(failed.is_err());
                return None;
            }
            Some(
                order(i)
                    .issue()
                    .await
                    .map(|invoice| (invoice.sequence.unwrap(), invoice.number.unwrap())),
            )
        })
    })
    .await;

    let issued: Vec<(i64, String)> = results
        .into_iter()
        .flatten()
        .map(|result| result.expect("every issue succeeds"))
        .collect();
    let rolled_back = (0..200).filter(|i| i % 7 == 3).count();
    assert_eq!(issued.len(), 200 - rolled_back);
    let sequences: BTreeSet<i64> = issued.iter().map(|(sequence, _)| *sequence).collect();
    let numbers: BTreeSet<&str> = issued.iter().map(|(_, number)| number.as_str()).collect();
    let all = i64::try_from(issued.len()).unwrap();
    assert_eq!(
        sequences,
        (1..=all).collect(),
        "the numbers have a gap or a repeat"
    );
    assert_eq!(numbers.len(), issued.len());
    assert_eq!(numbers.first(), Some(&"INV-2026-00001"));
    assert_eq!(
        numbers.last().copied(),
        Some(format!("INV-2026-{all:05}").as_str())
    );

    cluster
        .on(3, async || {
            testing::assert_issued_times(issued.len()).await;
            // One more, on any server, takes the next number.
            let next = order(0).issue().await.unwrap();
            assert_eq!(next.sequence, Some(all + 1));
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_servers_crediting_one_invoice_at_once_never_give_back_more_than_it_has() {
    let cluster = cluster(10).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let invoice = cluster
        .on(0, async || {
            Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Seat", eur("33.33")).quantity(5).tax(vat("19")))
                .issue()
                .await
                .unwrap()
        })
        .await;

    let seat = cluster
        .on(0, async || invoice.lines().first().await.unwrap().unwrap())
        .await;
    let results = race(&cluster, 10, |_| {
        let (invoice, seat) = (invoice.clone(), seat.clone());
        Box::pin(async move { invoice.credit().quantity(&seat, 1).await })
    })
    .await;
    let credited: Vec<Invoice> = results
        .iter()
        .filter_map(|result| result.as_ref().ok().cloned())
        .collect();
    let refused: Vec<String> = results
        .iter()
        .filter_map(|result| result.as_ref().err().map(ToString::to_string))
        .collect();
    assert_eq!(credited.len(), 5, "refusals: {refused:?}");
    assert!(
        refused
            .iter()
            .all(|refusal| refusal.contains("left to credit, so it can't credit 1")),
        "{refused:?}"
    );

    let mut numbers: Vec<i64> = credited
        .iter()
        .map(|credit_note| credit_note.sequence.unwrap())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [1, 2, 3, 4, 5]);
    let total = credited
        .iter()
        .try_fold(eur("0"), |sum, credit_note| sum.add(credit_note.total))
        .unwrap();
    assert_eq!(
        total, invoice.total,
        "the five fifths add up to the invoice"
    );
    cluster
        .on(7, async || {
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, invoice.total);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_servers_marking_one_invoice_paid_at_once_mark_it_once() {
    let cluster = cluster(10).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let invoice = cluster
        .on(0, async || order(0).issue().await.unwrap())
        .await;
    let results = race(&cluster, 10, |_| {
        let invoice = invoice.clone();
        Box::pin(async move { invoice.mark_paid().await.map(|paid| paid.status) })
    })
    .await;
    let paid = results.iter().filter(|result| result.is_ok()).count();
    let refused: Vec<&laravel::Error> = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .collect();
    assert_eq!(paid, 1, "{refused:?}");
    // ...and every other server is told it's done, which a webhook delivered twice ignores...
    assert!(
        refused.iter().all(|refusal| refusal.is_already_paid()),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_servers_issuing_at_once_never_number_an_invoice_whose_pdf_cant_be_made() {
    let cluster = cluster(10).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    // 20 issues on ten servers at once, every fourth for a buyer no font has a glyph of...
    let results = race(&cluster, 20, |i| {
        Box::pin(async move {
            let buyer = if i % 4 == 0 {
                "สมชาย ใจดี".to_owned()
            } else {
                format!("Customer {i}")
            };
            Invoice::make()
                .buyer(Party::new(buyer))
                .line(Line::new("Ticket", eur("49.00")))
                .issue()
                .await
                .map(|invoice| invoice.sequence)
        })
    })
    .await;
    let (issued, refused): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    assert!(
        refused
            .iter()
            .all(|refusal| refusal.as_ref().unwrap_err().is_render()),
        "{refused:?}"
    );
    assert_eq!(refused.len(), 5);
    // ...take no number, so the others are numbered 1 to 15, each once...
    let sequences: BTreeSet<i64> = issued
        .into_iter()
        .filter_map(|issued| issued.unwrap())
        .collect();
    assert_eq!(sequences, (1..=15).collect());
    cluster
        .on(3, async || testing::assert_issued_times(15).await)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_servers_invoicing_one_order_and_crediting_one_refund_at_once_make_one_of_each() {
    let cluster = cluster(10).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    // A shop's webhook for its order 7, delivered to ten servers at once...
    let results = race(&cluster, 10, |i| {
        Box::pin(async move { order(i).source("shop_orders", 7).issue().await })
    })
    .await;
    let (issued, refused): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    assert_eq!(issued.len(), 1, "{refused:?}");
    assert!(
        refused
            .iter()
            .all(|refusal| named(refusal.as_ref().unwrap_err(), "INV-2026-00001")),
        "{refused:?}"
    );
    let invoice = issued.into_iter().next().unwrap().unwrap();
    cluster
        .on(3, async || {
            // ...and again later, told which invoice it has.
            let again = order(0).source("shop_orders", 7).issue().await.unwrap_err();
            assert!(named(&again, "INV-2026-00001"), "{again}");
            let found = Invoice::of_source("shop_orders", 7).await.unwrap();
            assert_eq!(found.map(|found| found.id), Some(invoice.id));
            assert!(
                Invoice::of_source("shop_orders", 8)
                    .await
                    .unwrap()
                    .is_none()
            );
            testing::assert_issued_times(1).await;
        })
        .await;

    let results = race(&cluster, 10, |_| {
        let invoice = invoice.clone();
        Box::pin(async move {
            invoice
                .credit()
                .fixed_line(
                    Line::new("Ticket", eur("49.00")).tax(vat("20")),
                    [eur("9.80")],
                )
                .source("shop_refunds", 3)
                .await
        })
    })
    .await;
    let (credited, refused): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    assert_eq!(credited.len(), 1, "{refused:?}");
    assert!(
        refused
            .iter()
            .all(|refusal| named(refusal.as_ref().unwrap_err(), "CN-2026-00001")),
        "{refused:?}"
    );
    let credit_note = credited.into_iter().next().unwrap().unwrap();
    assert_eq!(credit_note.total, eur("58.80"));
    cluster
        .on(7, async || {
            let again = invoice
                .credit()
                .line(Line::new("Ticket", eur("49.00")))
                .source("shop_refunds", 3)
                .await
                .unwrap_err();
            assert!(named(&again, "CN-2026-00001"), "{again}");
            let found = Invoice::of_source("shop_refunds", 3).await.unwrap();
            assert_eq!(found.map(|found| found.id), Some(credit_note.id));
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, eur("58.80"));
        })
        .await;
}

/// Whether `error` is the refusal of a record's second document, naming its first.
fn named(error: &laravel::Error, first: &str) -> bool {
    error.is_already_issued()
        && error
            .to_string()
            .starts_with(&format!("{first} is issued already"))
}
