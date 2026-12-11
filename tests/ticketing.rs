//! laravel-ticketing's orders as invoices and its refunds as credit notes (the `ticketing`
//! feature).

#![cfg(feature = "ticketing")]

mod common;

use common::{Cluster, User, eur, user};
use laravel_invoices::prelude::*;
use laravel_ticketing::{Event, HasTickets, Order, Payment, TicketingServiceProvider};

impl HasTickets for User {}

async fn one() -> Cluster {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_providers(|providers| {
            providers.add(TicketingServiceProvider::new());
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paid_order_is_invoiced_line_for_line_and_its_refunds_credited_to_the_cent() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let taylor = user("Taylor").await;
            let concert = Event::create().name("Rust Fest").await.unwrap();
            let ga = concert
                .ticket_types()
                .create()
                .name("General admission")
                .capacity(100)
                .price(eur("49.00"))
                .await
                .unwrap();
            // VAT in the prices, a taxed booking fee a ticket, and a card fee kept on refunds...
            concert
                .tax_rates()
                .create()
                .name("VAT")
                .percent("20")
                .await
                .unwrap();
            concert
                .fees()
                .create()
                .name("Booking fee")
                .amount(eur("1.50"))
                .taxed(true)
                .await
                .unwrap();
            concert
                .fees()
                .create()
                .name("Card fee")
                .percent("2.5")
                .refundable(false)
                .await
                .unwrap();
            let hold = ga.hold(3).for_user(&taylor).await.unwrap();
            let checkout = hold.checkout().await.unwrap();
            let refused = Invoice::for_order(&checkout.order)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("it's pending: invoice an order once it's paid"),
                "{refused}"
            );
            let paid = hold.pay(Payment::offline("cash")).await.unwrap();
            let order = paid.order().clone();
            let tickets = paid.issue().await.unwrap();

            let invoice = Invoice::for_order(&order)
                .await
                .unwrap()
                .buyer(&taylor)
                .issue()
                .await
                .unwrap();
            assert_eq!((invoice.total, invoice.tax), (order.total, order.tax));
            assert_eq!(
                Invoice::of_order(&order)
                    .await
                    .unwrap()
                    .map(|found| found.id),
                Some(invoice.id)
            );
            let lines = invoice
                .lines()
                .order_by(InvoiceLine::id)
                .get()
                .await
                .unwrap();
            let described: Vec<&str> = lines.iter().map(|line| line.description.as_str()).collect();
            assert_eq!(described, ["General admission", "Booking fee", "Card fee"]);
            assert_eq!(lines[0].quantity, "3");
            assert!(
                lines[0]
                    .taxes
                    .iter()
                    .all(|tax| tax.inclusive && tax.percent == "20")
            );
            assert!(
                Invoice::for_order(&order)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("invoice already")
            );

            // One ticket back: its share of the ticket line, the booking fee and their VAT...
            let one = order.refund().tickets(&tickets[..1]).await.unwrap();
            let credit = invoice.credit_refund(&one).await.unwrap();
            assert_eq!((credit.total, credit.tax), (one.amount, one.tax));
            assert_eq!(credit.kind, InvoiceKind::CreditNote);
            // ...then the rest, which keeps the card fee.
            let order = Order::find_or_fail(order.id).await.unwrap();
            let rest = order.refund().await.unwrap();
            let credit = invoice.credit_refund(&rest).await.unwrap();
            assert_eq!((credit.total, credit.tax), (rest.amount, rest.tax));
            let order = Order::find_or_fail(order.id).await.unwrap();
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, order.refunded);

            let other = Invoice::make()
                .buyer(&taylor)
                .line(Line::new("Merch", eur("20.00")))
                .issue()
                .await
                .unwrap();
            assert!(
                other
                    .credit_refund(&rest)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("wasn't made for order")
            );
        })
        .await;
}
