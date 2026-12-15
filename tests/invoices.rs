//! Each feature's happy path, and every refusal, on one instance unless the test is about two.

mod common;

use common::{Cluster, User, cluster, configure, consulting, error, eur, user, vat};
use laravel::db;
use laravel::event;
use laravel::model::update;
use laravel::time::civil::date;
use laravel_invoices::prelude::*;
use laravel_invoices::{
    InvoiceCredited, InvoiceIssued, InvoicePaid, InvoiceVoided, InvoicesConfig, Reset, Series,
    TaxRounding, testing,
};

async fn one() -> Cluster {
    let cluster = cluster(1).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invoice_is_issued_with_its_number_its_totals_per_rate_and_its_dates() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let events = event::fake();
            let taylor = user("Taylor").await;
            let invoice = consulting(&taylor).await;

            assert_eq!(invoice.number.as_deref(), Some("INV-2026-00001"));
            assert_eq!(
                (invoice.kind, invoice.status),
                (InvoiceKind::Invoice, InvoiceStatus::Issued)
            );
            assert_eq!(invoice.issue_date, Some(date(2026, 12, 11)));
            assert_eq!(invoice.due_date, Some(date(2027, 1, 10)));
            // 3,600.00 of consulting and 240.00 of hosting less 24.00, at 20%...
            assert_eq!(
                (invoice.subtotal, invoice.tax, invoice.total),
                (eur("3816.00"), eur("763.20"), eur("4579.20"))
            );
            assert_eq!(invoice.taxes.len(), 1);
            assert_eq!(
                (
                    invoice.taxes[0].label(),
                    invoice.taxes[0].base,
                    invoice.taxes[0].amount
                ),
                ("VAT 20%".to_owned(), eur("3816.00"), eur("763.20"))
            );
            assert_eq!(invoice.seller.name, "Studio Nord GmbH");
            assert_eq!(invoice.seller.tax_id.as_deref(), Some("DE123456789"));
            assert_eq!(invoice.buyer.name, "Taylor");
            assert_eq!(invoice.buyer.email, Some(taylor.email.clone()));

            let lines = invoice.lines().get().await.unwrap();
            assert_eq!(lines.len(), 2);
            assert_eq!(
                (
                    lines[0].quantity.as_str(),
                    lines[0].unit.as_deref(),
                    lines[0].net,
                    lines[0].tax
                ),
                ("3", Some("hour"), eur("3600.00"), eur("720.00"))
            );
            assert_eq!(
                (
                    lines[1].discount,
                    lines[1].discount_percent.as_deref(),
                    lines[1].net,
                    lines[1].tax
                ),
                (eur("24.00"), Some("10"), eur("216.00"), eur("43.20"))
            );

            assert_eq!(taylor.invoices().get().await.unwrap().len(), 1);
            events
                .assert_dispatched_where::<InvoiceIssued>(|issued| issued.invoice.id == invoice.id);

            let second = consulting(&taylor).await;
            assert_eq!(second.number.as_deref(), Some("INV-2026-00002"));
            testing::assert_issued(|invoice| invoice.total == eur("4579.20")).await;
            testing::assert_issued_times(2).await;
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_changes_until_it_is_issued_and_then_never_again() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let buyer = Party::new("Acme SARL")
                .address("12 rue de la Paix")
                .postcode("75002")
                .city("Paris")
                .country("fr")
                .tax_id("FR12345678901");
            let draft = Invoice::make()
                .buyer(buyer)
                .line(Line::new("Design", eur("800.00")).tax(vat("20")))
                .save()
                .await
                .unwrap();
            assert!(draft.is_draft());
            assert_eq!(draft.number, None);
            assert_eq!(draft.total, eur("960.00"));
            assert_eq!(draft.buyer.country.as_deref(), Some("FR"));

            let setup = draft
                .add_line(Line::new("Setup", eur("150.00")).tax(vat("20")))
                .await
                .unwrap();
            let mut draft = Invoice::find_or_fail(draft.id).await.unwrap();
            assert_eq!(draft.total, eur("1140.00"));
            update!(draft {
                notes: "Thank you!"
            })
            .await
            .unwrap();
            setup.delete().await.unwrap();
            testing::assert_nothing_issued().await;

            let mut invoice = draft.issue().await.unwrap();
            assert_eq!(invoice.total, eur("960.00"));
            assert_eq!(invoice.notes.as_deref(), Some("Thank you!"));

            // An issued invoice, and each of its lines, never changes...
            let changed = update!(invoice { notes: "changed" }).await.unwrap_err();
            assert_eq!(
                error(&changed),
                Error::Issued {
                    invoice: "INV-2026-00001".into()
                }
            );
            assert!(
                changed
                    .to_string()
                    .contains("correct it with invoice.credit()")
            );
            assert!(matches!(
                error(
                    &invoice
                        .add_line(Line::new("More", eur("1.00")))
                        .await
                        .unwrap_err()
                ),
                Error::Issued { .. }
            ));
            let mut line = invoice.lines().first().await.unwrap().unwrap();
            assert!(matches!(
                error(
                    &update!(line {
                        description: "changed"
                    })
                    .await
                    .unwrap_err()
                ),
                Error::Issued { .. }
            ));
            assert!(matches!(
                error(&line.clone().delete().await.unwrap_err()),
                Error::Issued { .. }
            ));
            let added = InvoiceLine::create()
                .invoice_id(invoice.id)
                .description("Sneaked in")
                .quantity("1")
                .unit_price(eur("1.00"))
                .discount(eur("0"))
                .amount(eur("1.00"))
                .net(eur("1.00"))
                .tax(eur("0"))
                .total(eur("1.00"))
                .taxes(laravel::db::Json(Vec::new()))
                .await;
            assert!(matches!(error(&added.unwrap_err()), Error::Issued { .. }));
            assert!(matches!(
                error(&invoice.clone().delete().await.unwrap_err()),
                Error::Issued { .. }
            ));
            let fresh = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(
                (fresh.notes.as_deref(), fresh.total),
                (Some("Thank you!"), eur("960.00"))
            );
            assert_eq!(fresh.lines().count().await.unwrap(), 1);

            // ...and a draft can't be numbered or issued except by issue()...
            let mut draft = Invoice::make()
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            let refused = update!(draft {
                number: "INV-2026-99999"
            })
            .await
            .unwrap_err();
            assert!(
                matches!(error(&refused), Error::NotAllowed { .. }),
                "{refused}"
            );
            let refused = Invoice::create()
                .series("invoice")
                .status(InvoiceStatus::Issued)
                .buyer(Party::new("x"))
                .seller(Party::new("y"))
                .subtotal(eur("0"))
                .tax(eur("0"))
                .total(eur("0"))
                .credited(eur("0"))
                .taxes(laravel::db::Json(Vec::new()))
                .await;
            assert!(
                refused
                    .unwrap_err()
                    .to_string()
                    .contains("make one with Invoice::make()")
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_without_lines_a_buyer_or_a_seller_is_refused_and_takes_no_number() {
    let cluster = cluster_with_seller(None).await;
    cluster
        .on(0, async || {
            let refusal = |error: laravel::Error| error.to_string();
            let empty = Invoice::make()
                .buyer(Party::new("Acme"))
                .currency(eur("0").currency)
                .save()
                .await
                .unwrap();
            assert!(
                refusal(empty.issue().await.unwrap_err())
                    .contains("it has no lines: add one with invoice.add_line")
            );
            let nobody = Invoice::make().line(Line::new("Design", eur("1.00")));
            assert!(refusal(nobody.issue().await.unwrap_err()).contains("it has no buyer"));
            let unsold = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")));
            assert!(
                refusal(unsold.issue().await.unwrap_err()).contains("set INVOICES_SELLER_NAME")
            );
            let invalid = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")).quantity("1,5"));
            assert!(matches!(
                error(&invalid.issue().await.unwrap_err()),
                Error::InvalidLine { .. }
            ));
            let mixed = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .line(Line::new("Hosting", Money::of("1.00", "USD").unwrap()));
            assert!(
                refusal(mixed.save().await.unwrap_err()).contains("an invoice has one currency")
            );
            assert!(
                refusal(Invoice::make().save().await.unwrap_err())
                    .contains("give it a line, or a currency")
            );

            let sold = Invoice::make()
                .seller(Party::new("Shop Ltd"))
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap();
            assert_eq!(sold.number.as_deref(), Some("INV-2026-00001"));
            assert_eq!(
                Invoice::query().count().await.unwrap(),
                2,
                "the refused issues left nothing but the empty draft"
            );
        })
        .await;
}

/// A cluster of one whose seller is `name`, or none.
async fn cluster_with_seller(name: Option<&'static str>) -> Cluster {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_config(move |config, _| {
            config.section_mut::<InvoicesConfig>().seller_name = name.map(str::to_owned);
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_issued_on_two_servers_at_once_is_issued_once() {
    let cluster = cluster(2).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let draft = cluster
        .on(0, async || {
            Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap()
        })
        .await;
    let (first, second) = tokio::join!(
        cluster.on(0, async || draft.issue().await),
        cluster.on(1, async || draft.issue().await),
    );
    let (issued, refused) = match (first, second) {
        (Ok(issued), Err(refused)) | (Err(refused), Ok(issued)) => (issued, refused),
        other => panic!("one issue should win: {other:?}"),
    };
    assert_eq!(issued.number.as_deref(), Some("INV-2026-00001"));
    assert!(refused.is_already_issued(), "{refused}");
    cluster
        .on(1, async || {
            let next = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap();
            assert_eq!(next.number.as_deref(), Some("INV-2026-00002"));
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numbers_start_again_each_year_per_series_and_per_organization() {
    let provider = InvoicesServiceProvider::new()
        .series("pos", Series::new("POS-{number:6}").reset(Reset::Never));
    let cluster = common::cluster_of(1, provider).await;
    let issue = |series: Option<&'static str>, organization: Option<i64>| async move {
        let mut invoice = Invoice::make()
            .buyer(Party::new("Acme"))
            .line(Line::new("Design", eur("1.00")));
        if let Some(series) = series {
            invoice = invoice.series(series);
        }
        if let Some(organization) = organization {
            invoice = invoice.organization(organization);
        }
        invoice.issue().await.unwrap().number.unwrap()
    };
    cluster.travel_to("2026-12-31T22:00:00Z");
    let before: Vec<String> = cluster
        .on(0, async || {
            vec![
                issue(None, None).await,
                issue(None, None).await,
                issue(Some("pos"), None).await,
                issue(None, Some(7)).await,
            ]
        })
        .await;
    assert_eq!(
        before,
        [
            "INV-2026-00001",
            "INV-2026-00002",
            "POS-000001",
            "INV-2026-00001"
        ]
    );

    cluster.travel_to("2027-01-01T00:00:05Z");
    let after: Vec<String> = cluster
        .on(0, async || {
            vec![
                issue(None, None).await,
                issue(Some("pos"), None).await,
                issue(None, Some(7)).await,
                issue(None, Some(8)).await,
            ]
        })
        .await;
    assert_eq!(
        after,
        [
            "INV-2027-00001",
            "POS-000002",
            "INV-2027-00001",
            "INV-2027-00001"
        ]
    );
    cluster
        .on(0, async || {
            let unknown = Invoice::make()
                .series("shop")
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await;
            assert!(
                unknown
                    .unwrap_err()
                    .to_string()
                    .contains("isn't one the application numbers in")
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_dates_follow_the_timezone_and_never_go_back_in_a_series() {
    let cluster = common::cluster_with(2, |builder, i| {
        let _ = i;
        builder.with_env("INVOICES_TIMEZONE", "Pacific/Auckland")
    })
    .await;
    // 11:30 on the 11th in UTC is the 12th in Auckland...
    cluster.travel_to("2026-12-11T11:30:00Z");
    let first = cluster
        .on(0, async || {
            Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap()
        })
        .await;
    assert_eq!(first.issue_date, Some(date(2026, 12, 12)));
    // ...and a server whose clock is a day behind still dates the next number the 12th.
    cluster.apps[1].travel_to(
        "2026-12-10T11:30:00Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap(),
    );
    let second = cluster
        .on(1, async || {
            Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap()
        })
        .await;
    assert_eq!(
        (second.number.as_deref(), second.issue_date),
        (Some("INV-2026-00002"), Some(date(2026, 12, 12)))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_issue_that_rolls_back_gives_its_number_back() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let rolled_back = db::transaction(async |_| {
                let invoice = Invoice::make()
                    .buyer(Party::new("Acme"))
                    .line(Line::new("Design", eur("1.00")))
                    .issue()
                    .await?;
                assert_eq!(invoice.number.as_deref(), Some("INV-2026-00001"));
                Err::<(), _>(laravel::Error::msg(
                    "the payment failed after the invoice was issued",
                ))
            })
            .await;
            assert!(rolled_back.is_err());
            let invoice = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap();
            assert_eq!(invoice.number.as_deref(), Some("INV-2026-00001"));
            testing::assert_issued_times(1).await;
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn void_is_refused_unless_the_settings_allow_it() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let events = event::fake();
            let invoice = consulting(&user("Taylor").await).await;
            let refused = invoice.void().await.unwrap_err();
            assert!(matches!(error(&refused), Error::NotAllowed { .. }));
            let message = refused.to_string();
            for says in [
                "INV-2026-00001 can't be voided: voiding is off",
                "issue one with invoice.credit() instead",
                "France and Germany",
                "set INVOICES_ALLOW_VOID=true",
            ] {
                assert!(message.contains(says), "{message}");
            }
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(
                (invoice.status, invoice.voided_at),
                (InvoiceStatus::Issued, None)
            );
            events.assert_not_dispatched::<InvoiceVoided>();
        })
        .await;

    // The setting in code, as the environment's INVOICES_ALLOW_VOID=true sets it below...
    let allowed = common::cluster_with(1, |builder, _| {
        builder.with_config(|config, _| config.section_mut::<InvoicesConfig>().allow_void = true)
    })
    .await;
    allowed
        .on(0, async || {
            let invoice = consulting(&user("Taylor").await).await;
            assert_eq!(invoice.void().await.unwrap().status, InvoiceStatus::Void);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_issued_invoice_is_paid_or_voided_once() {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_env("INVOICES_ALLOW_VOID", "true")
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let events = event::fake();
            let taylor = user("Taylor").await;
            let invoice = consulting(&taylor).await;
            let paid = invoice.mark_paid().await.unwrap();
            assert_eq!(paid.status, InvoiceStatus::Paid);
            assert!(paid.paid_at.is_some());
            events.assert_dispatched_times::<InvoicePaid>(1);
            assert!(
                invoice
                    .mark_paid()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("INV-2026-00001 is paid already")
            );
            assert!(
                paid.void()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("it's paid: give the money back with invoice.credit()")
            );

            let unpaid = consulting(&taylor).await;
            let void = unpaid.void().await.unwrap();
            assert_eq!(
                (void.status, void.number.as_deref()),
                (InvoiceStatus::Void, Some("INV-2026-00002"))
            );
            events
                .assert_dispatched_where::<InvoiceVoided>(|voided| voided.invoice.id == unpaid.id);
            assert!(
                void.mark_paid()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("can't be marked paid: it's void")
            );
            assert!(
                void.credit()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("it's void, so there's nothing to give back")
            );

            let draft = Invoice::make()
                .buyer(&taylor)
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            assert!(
                draft
                    .mark_paid()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("it's a draft: issue() it first")
            );
            assert!(
                draft
                    .void()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("it's a draft")
            );
            assert!(matches!(
                error(&draft.credit().await.unwrap_err()),
                Error::NotAllowed { .. }
            ));

            let credited = consulting(&taylor).await;
            let hosting = &credited.lines().get().await.unwrap()[1];
            credited.credit().quantity(hosting, 1).await.unwrap();
            assert!(
                credited
                    .void()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("it has credit notes")
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_credit_note_gives_back_all_or_part_of_an_invoice_and_never_more() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let events = event::fake();
            let taylor = user("Taylor").await;
            let invoice = consulting(&taylor).await;

            // One of the three hours: its share of the line, 1,200.00 and 240.00 of VAT...
            let lines = invoice.lines().get().await.unwrap();
            let hour = invoice
                .credit()
                .quantity(&lines[0], 1)
                .notes("One hour too many")
                .await
                .unwrap();
            assert_eq!(hour.kind, InvoiceKind::CreditNote);
            assert_eq!(hour.number.as_deref(), Some("CN-2026-00001"));
            assert_eq!(hour.credited_invoice_id, Some(invoice.id));
            assert_eq!(hour.due_date, None);
            assert_eq!(
                (hour.subtotal, hour.tax, hour.total),
                (eur("1200.00"), eur("240.00"), eur("1440.00"))
            );
            assert_eq!(hour.notes.as_deref(), Some("One hour too many"));
            assert_eq!(hour.buyer, invoice.buyer);
            assert_eq!(taylor.invoices().count().await.unwrap(), 2);
            events.assert_dispatched_where::<InvoiceCredited>(|credited| {
                credited.credit_note.id == hour.id && credited.invoice.credited == eur("1440.00")
            });

            // More than is left of a line, or a line it doesn't have, is refused, and takes no
            // number...
            let refusal = |error: laravel::Error| error.to_string();
            assert!(
                refusal(invoice.credit().quantity(&lines[0], 3).await.unwrap_err())
                    .contains("has 2 of `Consulting` left to credit, so it can't credit 3")
            );
            let elsewhere = &consulting(&taylor).await.lines().get().await.unwrap()[0];
            assert!(
                refusal(invoice.credit().quantity(elsewhere, 1).await.unwrap_err())
                    .contains("has no line `Consulting`: credit one of its own lines")
            );
            assert!(
                refusal(invoice.credit().quantity(&lines[0], "x").await.unwrap_err())
                    .contains("give a number")
            );
            for nothing in ["0", "-1"] {
                assert!(
                    refusal(
                        invoice
                            .credit()
                            .quantity(&lines[0], nothing)
                            .await
                            .unwrap_err()
                    )
                    .contains(&format!(
                        "can't credit {nothing} of `Consulting`: credit more than 0 of it"
                    ))
                );
            }
            assert!(
                refusal(
                    invoice
                        .credit()
                        .line(Line::new("Too much", eur("5000.00")))
                        .await
                        .unwrap_err()
                )
                .contains(
                    "has 3139.20 EUR left to credit, and this credit note comes to 5000.00 EUR"
                )
            );

            // The rest: what's left of each line, to the cent...
            let rest = invoice.credit().await.unwrap();
            assert_eq!(rest.number.as_deref(), Some("CN-2026-00002"));
            assert_eq!(
                (rest.subtotal, rest.tax, rest.total),
                (eur("2616.00"), eur("523.20"), eur("3139.20"))
            );
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, invoice.total);
            assert_eq!(invoice.credit_notes().count().await.unwrap(), 2);
            assert!(
                refusal(invoice.credit().await.unwrap_err()).contains("has nothing left to credit")
            );
            assert!(
                refusal(
                    invoice
                        .credit()
                        .line(Line::new("Goodwill", eur("1.00")))
                        .await
                        .unwrap_err()
                )
                .contains("has 0.00 EUR left to credit")
            );

            // A goodwill line of its own, on another invoice...
            let other = consulting(&taylor).await;
            let goodwill = other
                .credit()
                .line(Line::new("Goodwill", eur("10.00")).tax(vat("20")))
                .await
                .unwrap();
            assert_eq!(
                (goodwill.number.as_deref(), goodwill.total),
                (Some("CN-2026-00003"), eur("12.00"))
            );
            assert_eq!(other.number.as_deref(), Some("INV-2026-00003"));
            assert!(
                refusal(rest.credit().await.unwrap_err()).contains("a credit note isn't credited")
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credits_of_a_line_in_parts_add_up_to_the_line_exactly() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            // 3 × 3.33 is 9.99, and its VAT 19% 1.90 (1.8981): a third of it can't be exact...
            let invoice = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Widget", eur("3.33")).quantity(3).tax(vat("19")))
                .issue()
                .await
                .unwrap();
            assert_eq!(invoice.total, eur("11.89"));
            let mut total = eur("0");
            let widget = &invoice.lines().get().await.unwrap()[0];
            for _ in 0..3 {
                let part = invoice.credit().quantity(widget, 1).await.unwrap();
                total = total.add(part.total).unwrap();
            }
            assert_eq!(total, invoice.total);
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, invoice.total);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn line_rounding_and_inclusive_prices_follow_the_settings() {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_env("INVOICES_TAX_ROUNDING", "line")
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let three = |tax: Tax| {
                Invoice::make()
                    .buyer(Party::new("Acme"))
                    .lines((0..3).map(move |_| Line::new("Book", eur("0.33")).tax(tax.clone())))
            };
            assert_eq!(three(vat("20")).issue().await.unwrap().tax, eur("0.21"));
            let included = three(vat("20").inclusive()).issue().await.unwrap();
            assert_eq!(
                (included.subtotal, included.tax, included.total),
                (eur("0.81"), eur("0.18"), eur("0.99"))
            );
        })
        .await;

    // The same settings in code, typed, as a typo there doesn't compile...
    let typed = common::cluster_with(1, |builder, _| {
        builder.with_config(|config, _| {
            let invoices = config.section_mut::<InvoicesConfig>();
            invoices.tax_rounding = TaxRounding::Line;
            invoices.rounding = Rounding::Down;
            invoices.reset = Reset::Never;
            invoices.number = "INV-{number:5}".to_owned();
        })
    })
    .await;
    typed.travel_to("2026-12-11T09:30:00Z");
    typed
        .on(0, async || {
            let books = Invoice::make()
                .buyer(Party::new("Acme"))
                .lines((0..3).map(|_| Line::new("Book", eur("0.33")).tax(vat("20"))))
                .issue()
                .await
                .unwrap();
            assert_eq!(books.tax, eur("0.18"), "each line's 0.066 rounded down");
            assert_eq!(books.number.as_deref(), Some("INV-00001"));
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_that_could_repeat_a_number_stop_the_application_and_name_the_setting() {
    for (setting, value, says) in [
        (
            "INVOICES_NUMBER",
            "INV-{number:5}",
            "add {year}, or set INVOICES_RESET=never",
        ),
        ("INVOICES_CREDIT_NOTE_NUMBER", "CN-{year}", "add {number}"),
        ("INVOICES_RESET", "monthly", "give `yearly` or `never`"),
        ("INVOICES_TAX_ROUNDING", "invoice", "give `total` or `line`"),
        (
            "INVOICES_ROUNDING",
            "nearest",
            "give a rounding mode such as `half_up`",
        ),
        ("INVOICES_TIMEZONE", "Europe/Paree", "give an IANA timezone"),
        (
            "INVOICES_DOWNLOAD_PATH",
            "/invoices/download",
            "give a path with {invoice} in it",
        ),
        (
            "INVOICES_DISK",
            "nowhere",
            "is `nowhere`, which isn't a disk: give one of",
        ),
        (
            "INVOICES_PATH",
            "../../outside",
            "give a directory inside the disk",
        ),
        ("INVOICES_LOCALE", "xx-not-a-locale", "isn't a locale"),
        (
            "INVOICES_SELLER_COUNTRY",
            "Germany",
            "give the country's ISO 3166 code",
        ),
    ] {
        // A value its type can't read stops it as the environment is read, the rest at boot...
        let message = match configure("sqlite::memory:", &std::env::temp_dir())
            .with_env(setting, value)
            .try_create()
        {
            Err(refused) => refused.to_string(),
            Ok(app) => app.boot().await.expect_err(setting).to_string(),
        };
        assert!(
            message.contains(setting) && message.contains(says),
            "{setting}: {message}"
        );
    }
    let never = configure("sqlite::memory:", &std::env::temp_dir())
        .with_env("INVOICES_NUMBER", "INV-{number:5}")
        .with_env("INVOICES_CREDIT_NOTE_NUMBER", "CN-{number:5}")
        .with_env("INVOICES_RESET", "never")
        .with_env("INVOICES_ROUNDING", "Half_Even")
        .with_env("INVOICES_PATH", "/billing/pdfs/")
        .with_env("INVOICES_LOCALE", "de_DE")
        .with_env("INVOICES_SELLER_COUNTRY", "fr");
    never.create().boot().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_buyer_model_keeps_its_details_and_finds_its_invoices() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let taylor = user("Taylor").await;
            let other: User = user("Abigail").await;
            consulting(&taylor).await;
            Invoice::make()
                .buyer(&other)
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            let theirs = taylor.invoices().get().await.unwrap();
            assert_eq!(theirs.len(), 1);
            assert_eq!(theirs[0].buyer_type.as_deref(), Some("users"));
            assert_eq!(other.invoices().count().await.unwrap(), 1);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_loaded_before_it_was_issued_never_changes_or_deletes_the_invoice() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let mut draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("800.00")))
                .save()
                .await
                .unwrap();
            let invoice = draft.issue().await.unwrap();
            let refused = update!(draft { notes: "changed" }).await.unwrap_err();
            assert!(matches!(error(&refused), Error::Issued { .. }), "{refused}");
            let refused = draft.clone().delete().await.unwrap_err();
            assert!(matches!(error(&refused), Error::Issued { .. }), "{refused}");
            let fresh = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!((fresh.notes, fresh.status), (None, InvoiceStatus::Issued));

            // ...nor does a line of it move to a draft, taking it off the invoice...
            let other = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Other", eur("1.00")))
                .save()
                .await
                .unwrap();
            let mut line = invoice.lines().first().await.unwrap().unwrap();
            let refused = update!(line {
                invoice_id: other.id
            })
            .await
            .unwrap_err();
            assert!(matches!(error(&refused), Error::Issued { .. }), "{refused}");
            assert_eq!(invoice.lines().count().await.unwrap(), 1);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_draft_row_says_of_credits_payments_and_its_pdf_never_reaches_its_invoice() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let first = consulting(&user("Taylor").await).await;

            // A draft whose row was written to say it's credited below nothing, paid, and kept
            // as the first invoice's PDF...
            let mut draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("100.00")))
                .save()
                .await
                .unwrap();
            update!(draft {
                credited: eur("-1000.00"),
                paid_at: Some(laravel::now().timestamp()),
                pdf_disk: Some("invoices".to_owned()),
                pdf_path: Some("invoices/INV-2026-00001.pdf".to_owned()),
            })
            .await
            .unwrap();
            let invoice = draft.issue().await.unwrap();
            assert_eq!(
                (invoice.credited, invoice.paid_at, invoice.status),
                (eur("0.00"), None, InvoiceStatus::Issued)
            );
            assert_ne!(invoice.pdf().await.unwrap(), first.pdf().await.unwrap());
            let over = invoice
                .credit()
                .line(Line::new("Goodwill", eur("1100.00")))
                .await
                .unwrap_err();
            assert!(matches!(error(&over), Error::OverCredit { .. }), "{over}");

            // ...and a credit note made as a draft row, past credit(), isn't issued...
            let made = Invoice::create()
                .kind(InvoiceKind::CreditNote)
                .series("credit_note")
                .credited_invoice_id(Some(first.id))
                .buyer(first.buyer.clone())
                .seller(first.seller.clone())
                .subtotal(eur("0"))
                .tax(eur("0"))
                .total(eur("0"))
                .credited(eur("0"))
                .taxes(laravel::db::Json(Vec::new()))
                .await
                .unwrap();
            made.add_line(Line::new("Everything", eur("4579.20")))
                .await
                .unwrap();
            let refused = Invoice::find_or_fail(made.id)
                .await
                .unwrap()
                .issue()
                .await
                .unwrap_err();
            assert!(
                matches!(error(&refused), Error::NotAllowed { .. }),
                "{refused}"
            );
            let all = first.credit().await.unwrap();
            assert_eq!(all.total, first.total);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_line_changed_through_the_model_is_priced_again_when_issued() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Consulting", eur("100.00")).tax(vat("20")))
                .save()
                .await
                .unwrap();
            let mut line = draft.lines().first().await.unwrap().unwrap();
            update!(line { quantity: "3" }).await.unwrap();
            let invoice = Invoice::find_or_fail(draft.id)
                .await
                .unwrap()
                .issue()
                .await
                .unwrap();
            let line = invoice.lines().first().await.unwrap().unwrap();
            assert_eq!((line.quantity.as_str(), line.amount), ("3", eur("300.00")));
            assert_eq!(invoice.total, eur("360.00"));

            // A line's amounts are the package's to give, as a credit's or an order's are...
            let draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Consulting", eur("100.00")).tax(vat("20")))
                .save()
                .await
                .unwrap();
            let mut line = draft.lines().first().await.unwrap().unwrap();
            let refused = update!(line { fixed: true }).await.unwrap_err();
            assert!(
                matches!(error(&refused), Error::InvalidLine { .. }),
                "{refused}"
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_credit_note_names_a_line_once_and_never_comes_to_nothing_or_less() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let invoice = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(
                    Line::new("Consulting", eur("100.00"))
                        .quantity(5)
                        .tax(vat("20")),
                )
                .line(Line::new("Books", eur("1000.00")).tax(Tax::new("VAT", "5.5")))
                .issue()
                .await
                .unwrap();
            let consulting = &invoice.lines().get().await.unwrap()[0];
            for twice in [
                invoice
                    .credit()
                    .quantity(consulting, 3)
                    .quantity(consulting, 3),
                invoice
                    .credit()
                    .quantity(consulting, 5)
                    .quantity(consulting, 5),
            ] {
                let refused = twice.await.unwrap_err();
                assert!(
                    matches!(error(&refused), Error::OverCredit { .. }),
                    "{refused}"
                );
            }
            for below in [
                Line::new("Rebooking fee", eur("-50.00")),
                Line::new("Rebooking fee", eur("50.00")).quantity(-1),
                Line::new("Nothing", eur("0.00")),
            ] {
                let refused = invoice.credit().line(below).await.unwrap_err();
                assert!(
                    matches!(
                        error(&refused),
                        Error::InvalidLine { .. } | Error::OverCredit { .. }
                    ),
                    "{refused}"
                );
            }
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(invoice.credited, eur("0.00"));
            assert_eq!(invoice.credit_notes().count().await.unwrap(), 0);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_takes_no_discount_past_its_price_or_below_nothing_and_no_price_below_nothing() {
    for refused in [
        Line::new("Design", eur("10.00")).discount(eur("50.00")),
        Line::new("Design", eur("10.00")).discount(eur("-5.00")),
        Line::new("Design", eur("-10.00")),
        Line::new("Deposit", eur("10.00"))
            .quantity(-1)
            .discount(eur("1.00")),
    ] {
        assert!(
            matches!(refused.check(), Err(Error::InvalidLine { .. })),
            "{refused:?}"
        );
    }
    let negative = Line::new("Design", eur("-10.00")).check().unwrap_err();
    assert!(
        negative
            .to_string()
            .contains("give a line that takes off a negative quantity instead"),
        "{negative}"
    );
    Line::new("Deposit paid", eur("10.00"))
        .quantity(-1)
        .check()
        .unwrap();
    Line::new("Design", eur("10.00"))
        .discount(eur("10.00"))
        .check()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_series_that_would_give_one_number_twice_stop_the_application() {
    for (series, pattern) in [
        ("pos", "INV-{year}-{number:5}"),
        ("pos", "INV-{year}-{number:6}"),
        ("credit_note", "INV-{year}-{number}"),
    ] {
        let refused = common::application("sqlite::memory:", &std::env::temp_dir())
            .with_providers(move |providers| {
                providers.add(InvoicesServiceProvider::new().series(series, Series::new(pattern)));
            })
            .create()
            .boot()
            .await;
        let message = refused.expect_err(pattern).to_string();
        assert!(message.contains("INVOICES_NUMBER"), "{pattern}: {message}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_due_days_no_calendar_holds_is_refused_not_a_panic() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let mut draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            update!(draft {
                due_days: Some(i64::MAX)
            })
            .await
            .unwrap();
            let refused = draft.issue().await.unwrap_err();
            assert!(refused.to_string().contains("due"), "{refused}");
            testing::assert_nothing_issued().await;
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_readmes_deposit_paid_takes_off_the_invoice() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            // README, "Lines, discounts and taxes": a deposit already paid has a negative
            // quantity, and no discount...
            let deposit =
                Line::new("Deposit paid", Money::of("500.00", "EUR").unwrap()).quantity(-1);
            deposit.check().unwrap();
            let draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", Money::of("800.00", "EUR").unwrap()))
                .line(deposit.clone())
                .save()
                .await
                .unwrap();
            assert_eq!(draft.total, eur("300.00"));
            let invoice = draft.issue().await.unwrap();
            assert_eq!(
                (invoice.number.as_deref(), invoice.total),
                (Some("INV-2026-00001"), eur("300.00"))
            );

            // ...with its tax taken off too, issued at once...
            let taxed = Invoice::make()
                .buyer(Party::new("Acme"))
                .line(Line::new("Design", eur("800.00")).tax(vat("20")))
                .line(deposit.tax(vat("20")))
                .issue()
                .await
                .unwrap();
            assert_eq!(
                (taxed.subtotal, taxed.tax, taxed.total),
                (eur("300.00"), eur("60.00"), eur("360.00"))
            );
            let lines = taxed.lines().get().await.unwrap();
            assert_eq!(
                (lines[1].discount, lines[1].total),
                (eur("0.00"), eur("-600.00"))
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_step_done_already_is_told_apart_from_one_not_allowed() {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_env("INVOICES_ALLOW_VOID", "true")
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let taylor = user("Taylor").await;
            let draft = Invoice::make()
                .buyer(&taylor)
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            let invoice = draft.issue().await.unwrap();

            // Done already: nothing changed, so a listener or a webhook delivered twice takes it
            // as done...
            let again = draft.issue().await.unwrap_err();
            assert_eq!(
                error(&again),
                Error::AlreadyIssued {
                    invoice: "INV-2026-00001".into()
                }
            );
            assert!(again.is_already_issued() && !again.is_not_allowed());
            let paid = invoice.mark_paid().await.unwrap();
            assert!(paid.mark_paid().await.unwrap_err().is_already_paid());
            let void = consulting(&taylor).await.void().await.unwrap();
            assert!(void.void().await.unwrap_err().is_already_voided());

            // ...not allowed: a refusal, which such a listener passes on...
            let other = Invoice::make()
                .buyer(&taylor)
                .line(Line::new("Design", eur("1.00")))
                .save()
                .await
                .unwrap();
            for refused in [
                paid.void().await.unwrap_err(),
                void.mark_paid().await.unwrap_err(),
                void.credit().await.unwrap_err(),
                other.mark_paid().await.unwrap_err(),
            ] {
                assert!(refused.is_not_allowed(), "{refused}");
                assert!(
                    !refused.is_already_issued()
                        && !refused.is_already_paid()
                        && !refused.is_already_voided()
                );
            }
        })
        .await;
}

/// `POST /invoices/{invoice}/pay` and `/credit`, as an application's JSON API routes them.
async fn pay(invoice: Invoice) -> laravel::Result<laravel::http::Json<Invoice>> {
    Ok(laravel::http::Json(invoice.mark_paid().await?))
}

async fn credit_all(invoice: Invoice) -> laravel::Result<laravel::http::Json<Invoice>> {
    Ok(laravel::http::Json(invoice.credit().await?))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_json_client_gets_a_code_a_plain_message_and_the_fields() {
    use laravel::testing::prelude::*;

    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_routing(|routing, _| {
            routing.routes(|route| {
                route.post("/invoices/{invoice}/pay", pay);
                route.post("/invoices/{invoice}/credit", credit_all);
            });
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let invoice = cluster
        .on(0, async || consulting(&user("Taylor").await).await)
        .await;
    let app = cluster.app();
    let at = |step: &str| format!("/invoices/{}/{step}", invoice.id);
    app.post(at("pay"))
        .json(serde_json::json!({}))
        .await
        .assert_ok();

    let again = app.post(at("pay")).json(serde_json::json!({})).await;
    again.assert_status(409).assert_json(serde_json::json!({
        "message": "INV-2026-00001 is paid already.",
        "error": "already_paid",
        "invoice": "INV-2026-00001",
    }));
    app.post(at("credit"))
        .json(serde_json::json!({}))
        .await
        .assert_ok();
    let over = app.post(at("credit")).json(serde_json::json!({})).await;
    over.assert_status(422)
        .assert_json_path("error", "over_credit")
        .assert_json_path("invoice", "INV-2026-00001")
        .assert_json_path(
            "message",
            "INV-2026-00001 has nothing left to credit: its credit notes gave back all of it.",
        );
    assert!(!over.text().contains("invoice.credit()"), "{}", over.text());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drafts_lines_come_back_in_the_order_they_were_added() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let draft = Invoice::make()
                .buyer(Party::new("Acme"))
                .lines(["Design", "Build", "Launch"].map(|name| Line::new(name, eur("1.00"))))
                .save()
                .await
                .unwrap();
            // A line changed since, which PostgreSQL then reads last without an order...
            let mut design = InvoiceLine::query()
                .filter(InvoiceLine::description.eq("Design"))
                .first()
                .await
                .unwrap()
                .unwrap();
            update!(design { quantity: "2" }).await.unwrap();
            let names: Vec<String> = (draft.lines().get().await.unwrap())
                .into_iter()
                .map(|line| line.description)
                .collect();
            assert_eq!(names, ["Design", "Build", "Launch"]);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_years_counter_is_made_before_the_first_issue_of_it_starts() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let counters = async || {
                db::table("invoice_counters")
                    .select(["series", "period", "number"])
                    .get::<(String, String, i64)>()
                    .await
                    .unwrap()
            };
            // Inside an application's transaction, which may roll it back, the issue makes it...
            let rolled_back = db::transaction(async |_| {
                Invoice::make()
                    .buyer(Party::new("Acme"))
                    .line(Line::new("Design", eur("1.00")))
                    .issue()
                    .await?;
                Err::<(), _>(laravel::Error::msg("the payment failed"))
            })
            .await;
            assert!(rolled_back.is_err());
            assert_eq!(counters().await, []);

            // ...but on its own, before its transaction, in one of its own, so servers issuing the
            // year's first number at once find it and take turns on it, even if this one fails...
            let refused = Invoice::make()
                .buyer(Party::new("Acme"))
                .currency(eur("0").currency)
                .issue()
                .await
                .unwrap_err();
            assert!(refused.is_incomplete(), "{refused}");
            assert_eq!(
                counters().await,
                [("invoice".to_owned(), "2026".to_owned(), 0)]
            );
            let first = consulting(&user("Taylor").await).await;
            assert_eq!(
                (first.number.as_deref(), first.issue_date),
                (Some("INV-2026-00001"), Some(date(2026, 12, 11)))
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixed_lines_keep_the_taxes_they_were_given_whatever_the_rounding() {
    for rounding in ["total", "line"] {
        let cluster = common::cluster_with(1, |builder, _| {
            builder.with_env("INVOICES_TAX_ROUNDING", rounding)
        })
        .await;
        cluster.travel_to("2026-12-11T09:30:00Z");
        cluster
            .on(0, async || {
                // Books whose 0.066 of VAT another system rounded down, where this one would
                // give 0.20 or 0.21 for the three...
                let book = || Line::new("Book", eur("0.33")).tax(vat("20"));
                let refusals = [
                    (book(), vec![], "was given 0 for 1"),
                    (book(), vec![eur("0.06"), eur("0.01")], "was given 2 for 1"),
                    (
                        book(),
                        vec![Money::of("0.06", "USD").unwrap()],
                        "give its taxes in its currency",
                    ),
                    (book(), vec![eur("-0.06")], "on its line's side of zero"),
                    (
                        Line::new("Deposit paid", eur("10.00"))
                            .quantity(-1)
                            .tax(vat("20")),
                        vec![eur("2.00")],
                        "on its line's side of zero",
                    ),
                ];
                for (line, taxes, message) in refusals {
                    let refused = Invoice::make()
                        .buyer(Party::new("Acme"))
                        .fixed_line(line, taxes)
                        .issue()
                        .await
                        .unwrap_err();
                    assert!(refused.is_invalid_line(), "{refused}");
                    assert!(refused.to_string().contains(message), "{refused}");
                }

                let draft = Invoice::make()
                    .buyer(Party::new("Acme"))
                    .fixed_line(book(), [eur("0.06")])
                    .fixed_line(book(), [eur("0.06")])
                    .fixed_line(book(), [eur("0.06")])
                    .save()
                    .await
                    .unwrap();
                assert_eq!(draft.tax, eur("0.18"));
                let invoice = draft.issue().await.unwrap();
                assert_eq!(
                    invoice.number.as_deref(),
                    Some("INV-2026-00001"),
                    "{rounding}"
                );
                assert_eq!(
                    (invoice.subtotal, invoice.tax, invoice.total),
                    (eur("0.99"), eur("0.18"), eur("1.17")),
                    "{rounding}"
                );
                assert_eq!(invoice.taxes[0].amount, eur("0.18"));
                for line in invoice.lines().get().await.unwrap() {
                    assert_eq!((line.tax, line.total), (eur("0.06"), eur("0.39")));
                }

                let refused = invoice.credit().fixed_line(book(), []).await.unwrap_err();
                assert!(refused.is_invalid_line(), "{refused}");
                let credit_note = invoice
                    .credit()
                    .fixed_line(book(), [eur("0.06")])
                    .await
                    .unwrap();
                assert_eq!(
                    (
                        credit_note.number.as_deref(),
                        credit_note.tax,
                        credit_note.total
                    ),
                    (Some("CN-2026-00001"), eur("0.06"), eur("0.39")),
                    "{rounding}"
                );
            })
            .await;
    }
}
