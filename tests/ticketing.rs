//! laravel-ticketing's orders as invoices and its refunds as credit notes (the `ticketing`
//! feature).

#![cfg(feature = "ticketing")]

mod common;

use common::{Cluster, User, eur, user};
use laravel_invoices::prelude::*;
use laravel_ticketing::{
    Event, FakeGateway, HasTickets, LineKind, Order, OrderLine, Payment, PaymentEvent, Ticket,
    TicketingServiceProvider, Webhook, Webhooks,
};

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

/// The invoice's lines against the order's, one to one: each ticket or seat line, a bundle's
/// ticket lines among them, and each fee the buyer pays, with its quantity, unit price, discount
/// and taxes as checkout worked them out.
async fn assert_one_to_one(order: &Order, invoice: &Invoice) {
    let lines: Vec<OrderLine> = order.lines().get().await.unwrap();
    let under = |line: &OrderLine, kind: LineKind| -> Vec<&OrderLine> {
        (lines.iter())
            .filter(|child| child.kind == kind && child.parent == Some(line.number))
            .collect()
    };
    let sold: Vec<&OrderLine> = (lines.iter())
        .filter(|line| match line.kind {
            LineKind::Ticket | LineKind::Seat => true,
            LineKind::Fee => !line.absorbed,
            _ => false,
        })
        .collect();
    let invoiced = (invoice.lines().get()).await.unwrap();
    assert_eq!(sold.len(), invoiced.len(), "{invoiced:#?}");
    for (sold, line) in sold.into_iter().zip(&invoiced) {
        let discount: i64 = (under(sold, LineKind::Discount).iter())
            .map(|discount| -discount.amount.amount)
            .sum();
        let taxes: Vec<(String, String, bool, Money)> = (under(sold, LineKind::Tax).iter())
            .map(|tax| {
                let percent = tax.percent.to_string();
                (tax.description.clone(), percent, tax.inclusive, tax.amount)
            })
            .collect();
        assert_eq!(
            (line.quantity.as_str(), line.unit_price),
            (sold.quantity.to_string().as_str(), sold.unit_price),
            "{}",
            line.description
        );
        assert_eq!(
            (line.amount.amount, line.discount.amount),
            (sold.amount.amount - discount, discount),
            "{}",
            line.description
        );
        let invoiced_taxes: Vec<(String, String, bool, Money)> = (line.taxes.iter())
            .map(|tax| {
                (
                    tax.name.clone(),
                    tax.percent.clone(),
                    tax.inclusive,
                    tax.amount,
                )
            })
            .collect();
        assert_eq!(invoiced_taxes, taxes, "{}", line.description);
    }
}

/// The descriptions of a document's lines, in order.
async fn described(invoice: &Invoice) -> Vec<String> {
    let lines = (invoice.lines().get()).await.unwrap();
    lines.into_iter().map(|line| line.description).collect()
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
            // VAT in the prices, as an integer; a taxed booking fee a ticket; a card fee kept on
            // refunds; one the organiser absorbs; and 12.5% off, as decimal text...
            concert
                .tax_rates()
                .create()
                .name("VAT")
                .percent(20)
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
            concert
                .fees()
                .create()
                .name("Processing")
                .percent(1)
                .absorbed(true)
                .await
                .unwrap();
            concert
                .promo_codes()
                .create()
                .code("EARLY")
                .percent_off("12.5")
                .await
                .unwrap();
            let hold = ga.hold(3).for_user(&taylor).await.unwrap();
            let checkout = hold.checkout().with_promo("EARLY").await.unwrap();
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
            assert!(order.discount.is_positive(), "{order:?}");
            let tickets = paid.issue().await.unwrap();

            let invoice = Invoice::for_order(&order)
                .await
                .unwrap()
                .buyer(&taylor)
                .issue()
                .await
                .unwrap();
            assert_eq!((invoice.total, invoice.tax), (order.total, order.tax));
            assert_one_to_one(&order, &invoice).await;
            assert_eq!(
                described(&invoice).await,
                ["General admission", "Booking fee", "Card fee"]
            );
            assert_eq!(
                Invoice::of_order(&order)
                    .await
                    .unwrap()
                    .map(|found| found.id),
                Some(invoice.id)
            );
            let again = Invoice::for_order(&order).await.unwrap_err();
            assert!(again.is_already_issued(), "{again}");
            assert!(
                again
                    .to_string()
                    .contains(&format!("{} is issued already", invoice.name()))
            );

            // One ticket back: its share of the ticket line, the booking fee and their VAT...
            let one = order.refund().tickets(&tickets[..1]).await.unwrap();
            let credit = invoice.credit_refund(&one).await.unwrap();
            assert_eq!((credit.total, credit.tax), (one.amount, one.tax));
            assert_eq!(credit.kind, InvoiceKind::CreditNote);
            assert_eq!(
                described(&credit).await,
                ["General admission", "Booking fee"]
            );
            // ...then the rest, which keeps the card fee...
            let order = Order::find_or_fail(order.id).await.unwrap();
            let rest = order.refund().await.unwrap();
            let credit = invoice.credit_refund(&rest).await.unwrap();
            assert_eq!((credit.total, credit.tax), (rest.amount, rest.tax));
            // ...and then the card fee too, as money, which 0.2 gives back of a refunded order.
            let order = Order::find_or_fail(order.id).await.unwrap();
            let kept = order.total.subtract(order.refunded).unwrap();
            let fee = order.refund().amount(kept).await.unwrap();
            let credit = invoice.credit_refund(&fee).await.unwrap();
            assert_eq!((credit.total, credit.tax), (fee.amount, fee.tax));
            assert_eq!(described(&credit).await, ["Card fee"]);
            let order = Order::find_or_fail(order.id).await.unwrap();
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, order.refunded);
            assert_eq!(invoice.credited, invoice.total);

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bundle_is_a_line_a_ticket_type_its_taxed_fee_one_tax_a_rate_and_money_refunds_credited_to_the_cent()
 {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let taylor = user("Taylor").await;
            let festival = Event::create().name("Rust Fest").await.unwrap();
            let saturday = festival
                .ticket_types()
                .create()
                .name("Saturday")
                .capacity(100)
                .price(eur("60.00"))
                .await
                .unwrap();
            let parking = festival
                .ticket_types()
                .create()
                .name("Parking")
                .capacity(100)
                .price(eur("10.00"))
                .await
                .unwrap();
            festival
                .tax_rates()
                .create()
                .name("VAT")
                .percent(20)
                .await
                .unwrap();
            parking
                .tax_rates()
                .create()
                .name("VAT")
                .percent("5.5")
                .await
                .unwrap();
            festival
                .fees()
                .create()
                .name("Booking fee")
                .amount(eur("0.99"))
                .taxed(true)
                .await
                .unwrap();
            festival
                .fees()
                .create()
                .name("Card fee")
                .percent("2.5")
                .refundable(false)
                .await
                .unwrap();
            let weekend = festival
                .bundles()
                .create()
                .name("Weekend")
                .price(eur("65.00"))
                .await
                .unwrap();
            weekend.add(&saturday).await.unwrap();
            weekend.add(&parking).await.unwrap();
            let paid = weekend
                .hold(2)
                .for_user(&taylor)
                .await
                .unwrap()
                .pay(Payment::offline("cash"))
                .await
                .unwrap();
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
            assert_one_to_one(&order, &invoice).await;
            assert_eq!(
                described(&invoice).await,
                [
                    "Weekend: Saturday",
                    "Weekend: Parking",
                    "Booking fee",
                    "Card fee"
                ]
            );
            // The booking fee is taxed as the tickets it's on, one tax a rate...
            let lines = (invoice.lines().get()).await.unwrap();
            let rates: Vec<&str> = (lines[2].taxes.iter())
                .map(|tax| tax.percent.as_str())
                .collect();
            assert_eq!(rates, ["20", "5.5"]);

            // Money alone, of every line; a bundle's tickets; then the card fee they kept, which
            // ticketing's totals of what's left split otherwise than the lines after the money...
            let goodwill = order.refund().amount(eur("5.00")).await.unwrap();
            let back = tickets[0].refund().await.unwrap();
            let order = Order::find_or_fail(order.id).await.unwrap();
            let rest = order.refund().await.unwrap();
            let order = Order::find_or_fail(order.id).await.unwrap();
            let kept = order.total.subtract(order.refunded).unwrap();
            let fee = order.refund().amount(kept).await.unwrap();
            for refund in [&goodwill, &back, &rest, &fee] {
                let credit = invoice.credit_refund(refund).await.unwrap();
                assert_eq!((credit.total, credit.tax), (refund.amount, refund.tax));
                // ...tickets given back count against their line, as a credit of it would...
                if refund.id == back.id {
                    let parking = &invoice.lines().get().await.unwrap()[1];
                    let again = invoice.credit().quantity(parking, 2).await.unwrap_err();
                    assert!(
                        again
                            .to_string()
                            .contains("has 1 of `Weekend: Parking` left"),
                        "{again}"
                    );
                }
            }
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, invoice.total);
        })
        .await;
}

/// What `work` made of `order`, run on four servers twice each at once, as a listener delivered
/// more than once is; each run that made nothing was refused as done already, which is all such
/// a listener ignores.
async fn at_once<F>(
    cluster: &Cluster,
    order: &Order,
    work: impl Fn(Order) -> F + Clone + Send + Sync + 'static,
) -> Vec<Invoice>
where
    F: Future<Output = laravel::Result<Invoice>> + Send,
{
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let (app, order, work) = (cluster.apps[i % 4].clone(), order.clone(), work.clone());
            tokio::spawn(async move { app.scope(async || work(order).await).await })
        })
        .collect();
    let mut made = Vec::new();
    for task in tasks {
        match task.await.unwrap() {
            Ok(document) => made.push(document),
            Err(refused) => assert!(refused.is_already_issued(), "{refused}"),
        }
    }
    made
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_order_is_invoiced_once_and_a_refund_credited_once_however_often_and_wherever_asked() {
    let cluster = common::cluster_with(4, |builder, _| {
        builder.with_providers(|providers| {
            providers.add(TicketingServiceProvider::new());
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let order = cluster
        .on(0, async || {
            let taylor = user("Taylor").await;
            let concert = Event::create().name("Rust Fest").await.unwrap();
            concert
                .tax_rates()
                .create()
                .name("VAT")
                .percent(20)
                .await
                .unwrap();
            let ga = concert
                .ticket_types()
                .create()
                .name("General admission")
                .capacity(100)
                .price(eur("49.00"))
                .await
                .unwrap();
            let paid = ga.hold(3).for_user(&taylor).await.unwrap();
            let paid = paid.pay(Payment::offline("cash")).await.unwrap();
            let order = paid.order().clone();
            paid.issue().await.unwrap();
            order
        })
        .await;
    // OrderPaid's listener, delivered at least once, run on every server at once...
    let invoices = at_once(&cluster, &order, |order| async move {
        Invoice::for_order(&order)
            .await?
            .buyer(Party::new("Taylor"))
            .issue()
            .await
    })
    .await;
    assert_eq!(invoices.len(), 1);

    // ...and RefundIssued's the same way, then once more later...
    cluster
        .on(0, async || {
            let tickets = order.tickets().get().await.unwrap();
            order.refund().tickets(&tickets[..1]).await.unwrap();
        })
        .await;
    let credit_notes = at_once(&cluster, &order, |order| async move {
        let refund = order.refunds().first().await?.expect("the refund");
        let invoice = Invoice::of_order(&order).await?.expect("its invoice");
        invoice.credit_refund(&refund).await
    })
    .await;
    assert_eq!(credit_notes.len(), 1);
    cluster
        .on(0, async || {
            let refund = order.refunds().first().await.unwrap().unwrap();
            let again = invoices[0].credit_refund(&refund).await.unwrap_err();
            assert!(again.to_string().contains("already"), "{again}");
            assert_eq!(credit_notes[0].source_id, Some(refund.id));
            let invoice = Invoice::find_or_fail(invoices[0].id).await.unwrap();
            assert_eq!(invoice.credited, refund.amount);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refund_the_gateway_couldnt_pay_keeps_its_credit_note_and_a_refund_made_again_is_credited_only_beyond_it()
 {
    let gateway = FakeGateway::new();
    let cluster = common::cluster_with(1, |builder, _| {
        let gateway = gateway.clone();
        builder.with_providers(|providers| {
            providers.add(TicketingServiceProvider::new().gateway(gateway));
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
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
            concert
                .tax_rates()
                .create()
                .name("VAT")
                .percent(20)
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
            // A ticket's refund credited, then failed at the gateway, as RefundFailed says...
            let bought = async || {
                let checkout = ga
                    .hold(3)
                    .for_user(&taylor)
                    .await
                    .unwrap()
                    .checkout()
                    .await
                    .unwrap();
                gateway.pay(&checkout.session_id).await.unwrap();
                let order = Order::find_or_fail(checkout.order.id).await.unwrap();
                let tickets = (order.tickets().order_by(Ticket::number).get())
                    .await
                    .unwrap();
                let invoice = Invoice::for_order(&order)
                    .await
                    .unwrap()
                    .buyer(&taylor)
                    .issue()
                    .await
                    .unwrap();
                let failed = tickets[0].refund().await.unwrap();
                let credit = invoice.credit_refund(&failed).await.unwrap();
                assert_eq!((credit.total, credit.tax), (failed.amount, failed.tax));
                let refund_id = gateway.refunds().last().unwrap().id.clone();
                Webhooks::receive(Webhook {
                    id: format!("evt_{refund_id}"),
                    gateway: "fake".into(),
                    kind: "refund.failed".into(),
                    event: Some(PaymentEvent::RefundFailed { refund_id }),
                })
                .await
                .unwrap();
                (order, invoice, failed, credit)
            };
            // Once the failed refund's money is made again, the invoice is credited what the
            // order's refunds gave back, the failed one's credit note standing for its own.
            let settled = async |order: &Order, invoice: &Invoice| {
                let order = Order::find_or_fail(order.id).await.unwrap();
                let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
                assert_eq!(invoice.credited, order.refunded);
                (order, invoice)
            };
            // The card fee the tickets kept, given back last, credits the invoice in full.
            let fee_back = async |order: &Order, invoice: &Invoice| {
                let (order, invoice) = settled(order, invoice).await;
                let fee = (order.refund())
                    .amount(order.total.subtract(order.refunded).unwrap())
                    .await
                    .unwrap();
                invoice.credit_refund(&fee).await.unwrap();
                let (_, invoice) = settled(&order, &invoice).await;
                assert_eq!(invoice.credited, invoice.total);
            };

            // Its money made again: its credit note gives that back already...
            let (order, invoice, failed, credit) = bought().await;
            let again = order.refund().amount(failed.amount).await.unwrap();
            for _ in 0..2 {
                let skipped = invoice.credit_refund(&again).await.unwrap_err();
                assert!(skipped.is_already_issued(), "{skipped}");
                assert!(skipped.to_string().contains(&credit.name()), "{skipped}");
            }
            settled(&order, &invoice).await;
            // ...so the tickets left, then the card fee they kept, are credited in full.
            let rest = order.refund().await.unwrap();
            let credit = invoice.credit_refund(&rest).await.unwrap();
            assert_eq!((credit.total, credit.tax), (rest.amount, rest.tax));
            fee_back(&order, &invoice).await;

            // Everything left, the failed ticket's money among it: what's beyond the credit note,
            // by its parts...
            let (order, invoice, failed, _) = bought().await;
            let rest = order.refund().await.unwrap();
            let credit = invoice.credit_refund(&rest).await.unwrap();
            assert_eq!(
                (credit.total, credit.tax),
                (
                    rest.amount.subtract(failed.amount).unwrap(),
                    rest.tax.subtract(failed.tax).unwrap()
                )
            );
            assert_eq!(
                described(&credit).await,
                ["General admission", "Booking fee"]
            );
            let lines = credit.lines().get().await.unwrap();
            assert_eq!(lines[0].quantity, "2");
            assert!(
                invoice
                    .credit_refund(&rest)
                    .await
                    .unwrap_err()
                    .is_already_issued()
            );
            fee_back(&order, &invoice).await;
        })
        .await;
}
