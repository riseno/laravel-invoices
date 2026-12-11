//! What invoices look like: the HTML against golden files, the PDF's text, the PDF kept on its
//! disk, the signed download route and the email.

mod common;

use common::{Cluster, application, cluster, cluster_with, eur, vat};
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::url;
use laravel_invoices::prelude::*;

async fn one() -> Cluster {
    let cluster = cluster(1).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
}

/// An invoice to a French company for consulting and hosting, with notes and payment terms.
fn acme() -> laravel_invoices::PendingInvoice {
    Invoice::make()
        .buyer(
            Party::new("Acme SARL")
                .address("12 rue de la Paix")
                .postcode("75002")
                .city("Paris")
                .country("FR")
                .tax_id("FR12345678901")
                .email("compta@acme.example"),
        )
        .line(
            Line::new("Consulting", eur("1200.00"))
                .quantity(3)
                .unit("hour")
                .tax(vat("20")),
        )
        .line(
            Line::new("Hosting", eur("20.00"))
                .quantity(12)
                .unit("month")
                .discount_percent(10)
                .tax(vat("20")),
        )
        .line(Line::new("Books", eur("49.99")).tax(Tax::new("VAT", "5.5")))
        .supplied_on(laravel::time::civil::date(2026, 11, 30))
        .payment_terms("Bank transfer to DE89 3704 0044 0532 0130 00 within 30 days.")
        .notes("Thank you for your business.")
}

/// `html` against `tests/golden/{name}`, or written there with `UPDATE_GOLDEN=1`.
fn golden(name: &str, html: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, html).unwrap();
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{name} is missing: run with UPDATE_GOLDEN=1"));
    assert_eq!(
        html, expected,
        "{name} changed: check it, then run with UPDATE_GOLDEN=1"
    );
}

/// The text of a PDF's pages, as a reader would copy it.
fn text(pdf: &[u8]) -> String {
    let document = lopdf::Document::load_mem(pdf).expect("a PDF");
    let pages: Vec<u32> = document.get_pages().keys().copied().collect();
    document.extract_text(&pages).expect("its text")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_html_of_an_invoice_a_draft_and_a_credit_note_is_as_the_golden_files_say() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let draft = acme().save().await.unwrap();
            golden("draft.html", draft.html().await.unwrap().as_str());
            let invoice = draft.issue().await.unwrap();
            golden("invoice.html", invoice.html().await.unwrap().as_str());
            let credit_note = invoice
                .credit()
                .quantity(&invoice.lines().get().await.unwrap()[0], 1)
                .notes("One hour too many.")
                .await
                .unwrap();
            golden(
                "credit-note.html",
                credit_note.html().await.unwrap().as_str(),
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_issued_invoices_pdf_is_kept_on_its_disk_and_never_changes() {
    let cluster = one().await;
    let (invoice, pdf) = cluster
        .on(0, async || {
            let invoice = acme().issue().await.unwrap();
            let invoice = Invoice::find_or_fail(invoice.id).await.unwrap();
            assert_eq!(
                invoice.pdf_path.as_deref(),
                Some("invoices/INV-2026-00001.pdf")
            );
            let pdf = invoice.pdf().await.unwrap();
            (invoice, pdf)
        })
        .await;
    assert!(pdf.starts_with(b"%PDF-"));
    let stored = std::fs::read(cluster.files.join("invoices/INV-2026-00001.pdf")).unwrap();
    assert_eq!(stored, pdf);

    let text = text(&pdf);
    for shown in [
        "Invoice",
        "INV-2026-00001",
        "Studio Nord GmbH",
        "DE123456789",
        "Acme SARL",
        "FR12345678901",
        "Consulting",
        "Hosting",
        "-10%",
        "VAT 20%",
        "VAT 5.5%",
        "€4,631.94",
        "11 December 2026",
        "30 November 2026",
        "10 January 2027",
    ] {
        assert!(text.contains(shown), "the PDF doesn't show {shown}: {text}");
    }

    // Rendered again, from nothing, it's the same file, byte for byte...
    cluster
        .on(0, async || {
            std::fs::remove_file(cluster.files.join("invoices/INV-2026-00001.pdf")).unwrap();
            Invoice::query()
                .filter(Invoice::id.eq(invoice.id))
                .update()
                .pdf_path(None::<String>)
                .pdf_disk(None::<String>)
                .await
                .unwrap();
            cluster
                .app()
                .command("invoices:pdf")
                .await
                .assert_successful();
            assert_eq!(
                Invoice::find_or_fail(invoice.id)
                    .await
                    .unwrap()
                    .pdf()
                    .await
                    .unwrap(),
                pdf
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drafts_pdf_is_marked_and_never_kept() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let draft = acme().save().await.unwrap();
            let text = text(&draft.pdf().await.unwrap());
            assert!(
                text.contains("Draft invoice")
                    && text.contains("DRAFT")
                    && text.contains(&format!("Draft {}", draft.id)),
                "{text}"
            );
            assert_eq!(
                Invoice::find_or_fail(draft.id).await.unwrap().pdf_path,
                None
            );
        })
        .await;
    assert!(!cluster.files.join("invoices").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_download_route_takes_a_signed_link_only() {
    let cluster = one().await;
    let app = cluster.app();
    let invoice = cluster.on(0, async || acme().issue().await.unwrap()).await;

    app.get(format!("/invoices/{}/download", invoice.id))
        .await
        .assert_forbidden();
    let link = cluster
        .on(0, async || {
            url::temporary_signed_route(laravel_invoices::download, 7.days(), &invoice).unwrap()
        })
        .await;
    let response = app.get(&link).await;
    response
        .assert_ok()
        .assert_download("INV-2026-00001.pdf")
        .assert_header("content-type", "application/pdf")
        .assert_header("cache-control", "private, no-store");
    assert!(response.text().starts_with("%PDF-"));

    app.travel(8.days());
    app.get(&link).await.assert_forbidden();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_download_route_is_at_the_path_the_settings_give_or_the_applications_own() {
    let signed = async |cluster: &Cluster, invoice: &Invoice| {
        cluster
            .on(0, async || {
                url::temporary_signed_route(laravel_invoices::download, 7.days(), invoice).unwrap()
            })
            .await
    };
    let moved = cluster_with(1, |builder, _| {
        builder.with_env("INVOICES_DOWNLOAD_PATH", "/billing/{invoice}/pdf")
    })
    .await;
    moved.travel_to("2026-12-11T09:30:00Z");
    let invoice = moved.on(0, async || acme().issue().await.unwrap()).await;
    let link = signed(&moved, &invoice).await;
    assert!(
        link.contains(&format!("/billing/{}/pdf?", invoice.id)),
        "{link}"
    );
    let app = moved.app();
    app.get(&link)
        .await
        .assert_ok()
        .assert_download("INV-2026-00001.pdf");
    app.get(format!("/billing/{}/pdf", invoice.id))
        .await
        .assert_forbidden();
    app.get(format!("/invoices/{}/download", invoice.id))
        .await
        .assert_not_found();

    // No route of the package's, and the application's own to its handler, signed as before,
    // which checks the signature itself, without ValidateSignature in front of it...
    let own = cluster_with(1, |builder, _| {
        builder
            .with_env("INVOICES_DOWNLOAD_ROUTE", "false")
            .with_routing(|routing, _| {
                routing.routes(|route| {
                    route.get("/account/invoices/{invoice}", laravel_invoices::download);
                });
            })
    })
    .await;
    own.travel_to("2026-12-11T09:30:00Z");
    let invoice = own.on(0, async || acme().issue().await.unwrap()).await;
    let link = signed(&own, &invoice).await;
    assert!(
        link.contains(&format!("/account/invoices/{}?", invoice.id)),
        "{link}"
    );
    let app = own.app();
    app.get(&link)
        .await
        .assert_ok()
        .assert_download("INV-2026-00001.pdf");
    app.get(format!("/account/invoices/{}", invoice.id))
        .await
        .assert_forbidden();
    app.get(format!("/invoices/{}/download", invoice.id))
        .await
        .assert_not_found();
    app.get(format!("{link}&utm_source=newsletter"))
        .await
        .assert_forbidden();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_email_has_the_kept_pdf_attached() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let invoice = acme().issue().await.unwrap();
            let mail = mail::fake();
            mail::to("compta@acme.example").send(InvoiceMail::new(&invoice).await.unwrap()).await.unwrap();
            mail.assert_sent_where::<InvoiceMail>(|sent| {
                sent.has_to("compta@acme.example")
                    && sent.subject() == "Invoice INV-2026-00001 from Studio Nord GmbH"
                    && sent.html().is_some_and(|html| html.contains("invoice INV-2026-00001 from Studio Nord GmbH, for €4,631.94, due 10 January 2027"))
                    && sent.mailable().invoice.total == "€4,631.94"
            });
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_application_overrides_the_html_and_the_pdf_templates() {
    let base = std::env::temp_dir().join(format!("invoices-override-{}", std::process::id()));
    let views = base.join("resources/views/vendor/invoices");
    std::fs::create_dir_all(&views).unwrap();
    std::fs::write(
        views.join("invoice.html"),
        "<h1>Rechnung {{ invoice.number }}</h1>",
    )
    .unwrap();
    std::fs::write(
        views.join("invoice.typ"),
        "#let invoice = json(\"invoice.json\")\nRechnung #invoice.number über #invoice.total",
    )
    .unwrap();

    let cluster = one().await;
    let app = application(&cluster.url, &cluster.files)
        .for_testing(&base)
        .with_providers(|providers| {
            providers.add(InvoicesServiceProvider::new());
        })
        .create();
    app.travel_to(
        "2026-12-11T09:30:00Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap(),
    );
    app.scope(async || {
        let invoice = acme().issue().await.unwrap();
        assert_eq!(
            invoice.html().await.unwrap().as_str(),
            "<h1>Rechnung INV-2026-00001</h1>"
        );
        let text = text(&invoice.pdf().await.unwrap());
        assert!(text.contains("Rechnung INV-2026-00001"), "{text}");
    })
    .await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn money_is_shown_in_the_locale_the_settings_name() {
    let cluster =
        common::cluster_with(1, |builder, _| builder.with_env("INVOICES_LOCALE", "de-DE")).await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let document = acme().issue().await.unwrap().document().await.unwrap();
            assert_eq!(document.total, "4.631,94\u{a0}€");
            assert_eq!(document.lines[0].unit_price, "1.200,00\u{a0}€");
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_buyers_and_sellers_write_is_text_in_the_html_the_pdf_and_the_email() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let invoice = Invoice::make()
                .seller(Party::new("Evil\r\nBcc: everyone@evil.example"))
                .buyer(Party::new("<script>alert(1)</script>").address("#read(\"/etc/passwd\")"))
                .line(Line::new(
                    "#image(\"https://evil.example/x.png\") *bold* $x$",
                    eur("10.00"),
                ))
                .notes("{{ 7*7 }} #panic(\"boom\")")
                .issue()
                .await
                .unwrap();
            let html = invoice.html().await.unwrap().into_string();
            assert!(
                !html.contains("<script>") && html.contains("&lt;script&gt;alert(1)"),
                "{html}"
            );
            assert!(html.contains("{{ 7*7 }}"), "{html}");
            let text = text(&invoice.pdf().await.unwrap());
            for shown in ["#read(", "/etc/passwd", "#image(", "*bold*", "#panic("] {
                assert!(text.contains(shown), "the PDF doesn't show {shown}: {text}");
            }

            // ...and a name's line break is a space in the subject, not a header of its own...
            let mail = mail::fake();
            mail::to("compta@acme.example")
                .send(InvoiceMail::new(&invoice).await.unwrap())
                .await
                .unwrap();
            mail.assert_sent_where::<InvoiceMail>(|sent| {
                sent.subject() == "Invoice INV-2026-00001 from Evil Bcc: everyone@evil.example"
                    && sent
                        .html()
                        .is_some_and(|html| html.contains("&lt;script&gt;"))
            });
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_at_an_invoices_path_that_isnt_its_pdf_is_never_served_or_written_over() {
    let cluster = one().await;
    cluster
        .on(0, async || {
            let first = acme().issue().await.unwrap();
            let kept = first.pdf().await.unwrap();
            // Kept, then a crash before it was recorded: the same bytes, used as they are...
            Invoice::query()
                .filter(Invoice::id.eq(first.id))
                .update()
                .pdf_path(None::<String>)
                .pdf_disk(None::<String>)
                .await
                .unwrap();
            let first = Invoice::find_or_fail(first.id).await.unwrap();
            assert_eq!(first.pdf().await.unwrap(), kept);

            // ...but restored to a backup from before it, the database gives its number to
            // another buyer, whose invoice never shows the first one's PDF...
            for table in ["invoice_lines", "invoices", "invoice_counters"] {
                laravel::db::table(table).delete().await.unwrap();
            }
            let second = Invoice::make()
                .buyer(Party::new("Another buyer"))
                .line(Line::new("Design", eur("1.00")))
                .issue()
                .await
                .unwrap();
            assert_eq!(second.number.as_deref(), Some("INV-2026-00001"));
            let refused = second.pdf().await.unwrap_err().to_string();
            assert!(
                refused.contains("INVOICES_PATH has invoices/INV-2026-00001.pdf on the disk `invoices` already, and it's another document's"),
                "{refused}"
            );
            assert!(InvoiceMail::new(&second).await.is_err());
            cluster
                .app()
                .command("invoices:pdf")
                .await
                .assert_failed()
                .assert_error_output_contains("once the disk, the template or the fonts are fixed");
        })
        .await;
    let file = std::fs::read(cluster.files.join("invoices/INV-2026-00001.pdf")).unwrap();
    assert!(text(&file).contains("Acme SARL"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invoice_whose_pdf_cant_be_made_is_never_issued_and_takes_no_number() {
    let cluster = one().await;
    let zhang = || {
        Invoice::make()
            .buyer(Party::new("张伟"))
            .line(Line::new("Design\u{7}\u{1b}[31m", eur("1.00")))
            .notes("Paid\tin full.\nThank you.")
    };
    let draft = cluster
        .on(0, async || {
            let events = laravel::event::fake();
            // Issued at once, or saved and issued later, it's refused before it takes a number...
            let refused = zhang().issue().await.unwrap_err();
            assert!(refused.is_render(), "{refused}");
            let message = refused.to_string();
            assert!(
                message.contains("no font has `伟` (U+4F1F), `张` (U+5F20)")
                    && message.contains("to resources/fonts"),
                "{message}"
            );
            let draft = zhang().save().await.unwrap();
            assert!(draft.issue().await.unwrap_err().is_render());
            let draft = Invoice::find_or_fail(draft.id).await.unwrap();
            assert_eq!(
                (draft.status, draft.number.as_deref()),
                (InvoiceStatus::Draft, None)
            );
            laravel_invoices::testing::assert_nothing_issued().await;
            events.assert_not_dispatched::<laravel_invoices::InvoiceIssued>();
            // ...so the next invoice takes the first number...
            let next = acme().issue().await.unwrap();
            assert_eq!(next.number.as_deref(), Some("INV-2026-00001"));
            draft
        })
        .await;

    // ...and with fonts that have the name in the application's resources/fonts, it's issued, its
    // characters shown and its control characters left out...
    let base = std::env::temp_dir().join(format!("invoices-fonts-{}", std::process::id()));
    std::fs::create_dir_all(base.join("resources/fonts")).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/test-glyphs.ttf"),
        base.join("resources/fonts/test-glyphs.ttf"),
    )
    .unwrap();
    let app = application(&cluster.url, &cluster.files)
        .for_testing(&base)
        .with_providers(|providers| {
            providers.add(InvoicesServiceProvider::new());
        })
        .create();
    app.travel_to(
        "2026-12-11T09:30:00Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap(),
    );
    app.scope(async || {
        let invoice = draft.issue().await.unwrap();
        assert_eq!(invoice.number.as_deref(), Some("INV-2026-00002"));
        let text = text(&invoice.pdf().await.unwrap());
        assert!(
            text.contains("张伟") && text.contains("Design[31m"),
            "{text}"
        );
    })
    .await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invoice_whose_disk_cant_keep_its_pdf_is_never_issued() {
    // A disk the application defines, which reads through itself, so it can't be opened...
    let cluster = cluster_with(1, |builder, _| {
        builder
            .with_env("INVOICES_DISK", "looped")
            .with_config(|config, _| {
                config.filesystems.add_disk(
                    "looped",
                    laravel::config::filesystems::ReadThroughDisk::new("looped", "invoices"),
                );
            })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let refused = acme().issue().await.unwrap_err();
            assert!(refused.is_config(), "{refused}");
            assert!(
                refused
                    .to_string()
                    .starts_with("INVOICES_DISK is `looped`, which can't keep PDFs"),
                "{refused}"
            );
            laravel_invoices::testing::assert_nothing_issued().await;
        })
        .await;
}

/// `GET /invoices/{invoice}`, as an application's own page routes it.
async fn show(invoice: Invoice) -> laravel::Result<laravel::view::Html> {
    invoice.html().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invoices_html_is_a_response_of_its_own() {
    let cluster = cluster_with(1, |builder, _| {
        builder.with_routing(|routing, _| {
            routing.routes(|route| {
                route.get("/invoices/{invoice}", show);
            });
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    let invoice = cluster.on(0, async || acme().issue().await.unwrap()).await;
    let page = cluster.app().get(format!("/invoices/{}", invoice.id)).await;
    page.assert_ok()
        .assert_header_contains("content-type", "text/html");
    assert!(page.text().contains("<h1>Invoice</h1>"), "{}", page.text());
}
