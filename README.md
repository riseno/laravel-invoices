# laravel-invoices

Invoices for [Laravel Rust](https://laravel.com/rust): gap-free numbering across servers, line
items with discounts and taxes, totals per rate, credit notes, and HTML and PDF output that never
changes after issue, on [laravel-currency](https://github.com/riseno/laravel-currency)'s `Money`.

## At a glance

```rust,no_run
use laravel_invoices::prelude::*;
# use laravel::time::ToSpan;

# async fn example(user: impl HasInvoices) -> laravel::Result<()> {
let invoice = Invoice::make()
    .buyer(&user)                                              // impl HasInvoices for User {}, or a Party
    .line(Line::new("Consulting", Money::of("1200.00", "EUR")?).quantity(3).unit("hour").tax(Tax::new("VAT", "20")))
    .line(Line::new("Hosting", Money::of("20.00", "EUR")?).discount_percent(10).tax(Tax::new("VAT", "20")))
    .due_in(30)
    .issue()
    .await?;                                                   // INV-2026-00001, gap-free on every server

invoice.total;                                                 // 4,341.60 EUR: subtotal, tax and taxes per rate
let draft = Invoice::make().buyer(&user).line(Line::new("Design", Money::of("800.00", "EUR")?)).save().await?;
// a draft changes; an issued invoice never does: update!(invoice { .. }) is Err(Error::Issued)

invoice.mark_paid().await?;                                    // InvoicePaid; void() only with INVOICES_ALLOW_VOID
let consulting = &invoice.lines().get().await?[0];             // in the order they were added
let credit_note = invoice.credit().quantity(consulting, 1).await?; // CN-2026-00001, 1 hour at its share

let html = invoice.html().await?;                              // a response, from the invoices::invoice view
# #[cfg(feature = "pdf")] {
let pdf = invoice.pdf().await?;                                // Typst PDF/A-3, kept on INVOICES_DISK at issue
let link = laravel::url::temporary_signed_route(laravel_invoices::download, 7.days(), &invoice)?;
laravel::mail::to("billing@acme.example").send(InvoiceMail::new(&invoice).await?).await?;  // PDF attached
# }
let theirs = user.invoices().find_or_fail(invoice.id).await?;  // or a 404 for anyone else's
# Ok(()) }
```

`docs/api.md` lists every public item, setting, event, error and table.

- [Install](#install)
- [Issue an invoice](#issue-an-invoice)
- [Lines, discounts and taxes](#lines-discounts-and-taxes)
- [Sellers and buyers](#sellers-and-buyers)
- [Drafts](#drafts)
- [Numbers](#numbers)
- [Paid and void](#paid-and-void)
- [Credit notes](#credit-notes)
- [Invoice an amount another system computed](#invoice-an-amount-another-system-computed)
- [Show, download and send it](#show-download-and-send-it)
- [Listen for events](#listen-for-events)
- [Refusals](#refusals)
- [Invoice ticketing orders](#invoice-ticketing-orders)
- [Run on many servers](#run-on-many-servers)
- [Test your application](#test-your-application)
- [E-invoicing](#e-invoicing)
- [What isn't supported yet](#what-isnt-supported-yet)

## Install

Requirements: Rust 1.99 and `laravel-rust` 0.7.0, on SQLite, PostgreSQL or MySQL. laravel-invoices
0.4 is for Laravel Rust 0.7; 0.3 is for Laravel Rust 0.5, 0.2 for Laravel Rust 0.4 and 0.1 for
Laravel Rust 0.3.

```toml
[dependencies]
laravel-invoices = "0.4"   # features: "organization", "ticketing"
laravel-currency = "0.4"   # Money, as the examples use it
```

`laravel_invoices::prelude` has laravel-currency's `Money`, `Currency` and `Rounding` too.
laravel-currency's own provider isn't needed for invoices: register it only for its exchange
rates, its `money` view filter or its validation rules.

Register the provider, set who sells, then run `migrate`:

```rust,no_run
# let app = laravel::Application::configure()
.with_providers(|providers| {
    providers.add(laravel_invoices::InvoicesServiceProvider::new());
})
# ;
```

```ini
INVOICES_SELLER_NAME="Studio Nord GmbH"
INVOICES_SELLER_ADDRESS="Lindenstraße 12"
INVOICES_SELLER_POSTCODE=10115
INVOICES_SELLER_CITY=Berlin
INVOICES_SELLER_COUNTRY=DE
INVOICES_SELLER_TAX_ID=DE123456789
```

The provider adds the `invoices`, `invoice_lines` and `invoice_counters` tables (migrations
named `0001_01_02_*`, so they run before yours), the `invoices::invoice` and `invoices::mail`
views, and with the default `pdf` feature the signed download route and the `invoices:pdf`
command. A number pattern that could repeat a number, or a setting that isn't one of its values,
such as a disk that isn't defined, a path that leaves the disk, a locale or a country code that
isn't one, stops the application starting with an error that names it.

## Issue an invoice

```rust,no_run
use laravel_invoices::prelude::*;
# use laravel::time::ToSpan;

# async fn example(user: impl HasInvoices) -> laravel::Result<()> {
let invoice = Invoice::make()
    .buyer(&user)
    .line(Line::new("Annual plan", Money::of("240.00", "EUR")?).tax(Tax::new("VAT", "20")))
    .issue()
    .await?;

assert_eq!(invoice.number.as_deref(), Some("INV-2026-00001"));
assert_eq!(invoice.total, Money::of("288.00", "EUR")?);
# Ok(()) }
```

`issue()` saves the invoice and issues it in one transaction: it gets the next number in its
series, an issue date (today in `INVOICES_TIMEZONE`), a due date (`INVOICES_DUE_DAYS`, 30, or
`.due_in(14)`, `.due_on(date)`), and its totals, which never change after. `.supplied_on(date)`,
`.notes(..)` and `.payment_terms(..)` add the rest. It fails, and takes no number, for an invoice
without lines, a buyer or a seller, and for one whose PDF can't be made: with the `pdf`
feature, the PDF is rendered before the number is taken, so a name no font has fails with
`Error::Render` and the invoice stays a draft.

## Lines, discounts and taxes

```rust
use laravel_currency::Money;
use laravel_invoices::{Line, Tax};

let consulting = Line::new("Consulting", Money::of("150.00", "EUR")?)
    .quantity("7.5")                          // an integer or decimal text, never a float
    .unit("hour")
    .discount_percent(10)                     // or .discount(Money::of("50.00", "EUR")?)
    .tax(Tax::new("VAT", "20"));              // added to the price
let book = Line::new("Book", Money::of("21.10", "EUR")?).tax(Tax::new("VAT", "5.5").inclusive()); // in it
let ny = Line::new("Hosting", Money::of("20.00", "USD")?)
    .tax(Tax::new("State tax", "4"))
    .tax(Tax::new("City tax", "4.875"));     // each a percent of the same price
# Ok::<_, laravel_currency::Error>(())
```

Every amount is laravel-currency's `Money`, and every rounding names its mode:
`INVOICES_ROUNDING` (default `half_up`). `INVOICES_TAX_ROUNDING` decides where taxes are
rounded:

- `total` (default): each rate's tax once, on the invoice's lines at that rate, as EN 16931 does
  (BR-CO-17) and as German and French invoices expect. The rate's tax is then shared back over
  its lines, the odd cents to the largest remainders, so the lines add up to the invoice.
- `line`: each line's tax, added up, as US sales tax often is and as laravel-ticketing does.

Either way `subtotal + tax == total`, and `invoice.taxes` has one `TaxTotal` per rate: its
label (`VAT 20%`), base and amount.

A price is never below zero, and a discount takes off from nothing up to what the line comes
to. A line that takes off, such as a deposit already paid, has a negative quantity, and no
discount: `Line::new("Deposit paid", Money::of("500.00", "EUR")?).quantity(-1)`.

A line that's exempt from VAT, or zero-rated, has a rate of `"0"` of its own, named as the
invoice should say, so the tax breakdown shows its base, and the notes give the reason:

```rust
# use laravel_currency::Money;
use laravel_invoices::{Invoice, Line, Tax};

let workshop = Line::new("Workshop", Money::of("300.00", "EUR")?).tax(Tax::new("VAT", "0"));
let invoice = Invoice::make().line(workshop).notes("Exempt from VAT under § 4 Nr. 21 UStG.");
# Ok::<_, laravel_currency::Error>(())
```

## Sellers and buyers

The seller is `INVOICES_SELLER_*` unless an invoice names another; the buyer is a model, through
`HasInvoices`, or details given inline. Both are copied onto the invoice when it's made, so a
customer who moves later doesn't change their old invoices.

```rust,no_run
use laravel::model::model;
use laravel_invoices::prelude::*;

#[model]
pub struct User {
    pub id: u64,
    pub name: String,
    pub email: String,
    pub vat_number: Option<String>,
}

impl HasInvoices for User {
    fn billing_details(&self) -> Party {                 // by default: its name and email
        Party { tax_id: self.vat_number.clone(), ..Party::new(&self.name).email(&self.email) }
    }
}

# async fn example(user: User) -> laravel::Result<()> {
let to_a_company = Invoice::make()
    .seller(Party::new("Studio Nord GmbH").country("DE").tax_id("DE123456789"))
    .buyer(Party::new("Acme SARL").address("12 rue de la Paix").postcode("75002").city("Paris").country("FR"));
let theirs = user.invoices().get().await?;               // invoices made out to the user
# Ok(()) }
```

`user.invoices().find_or_fail(id)` is one of the user's, or a `404` for anyone else's, as
Cashier's `findInvoiceOrFail` is.

With the `organization` feature, `.seller(&organization)` sells as a laravel-organization
organization: its name, and the details in its settings' `invoices` object, numbered apart from
other organizations':

```json
{ "address": ["Torstraße 9"], "postcode": "10115", "city": "Berlin", "country": "DE", "tax_id": "DE987654321" }
```

`address` is a street line, or a list of them; `region` and `email` may be there too, each
text, and `country` an ISO 3166 code. Any other key or shape fails `save()` and `issue()` with
`Error::Config` naming it, such as `settings.invoices.postcode`. Without the feature,
`.organization(id)` numbers an invoice for a seller organization of your own.

## Drafts

```rust,no_run
use laravel::model::update;
use laravel_invoices::prelude::*;

# async fn example(user: impl HasInvoices) -> laravel::Result<()> {
let mut draft = Invoice::make().buyer(&user).line(Line::new("Design", Money::of("800.00", "EUR")?)).save().await?;
draft.add_line(Line::new("Setup", Money::of("150.00", "EUR")?)).await?;   // totals worked out again
update!(draft { notes: "Thank you!" }).await?;
let mut invoice = draft.issue().await?;

let refused = update!(invoice { notes: "Changed" }).await;                  // Err(Error::Issued)
# let _ = refused;
# Ok(()) }
```

A draft, and its lines, can change or be deleted. Once issued, a write to the invoice or a line
of it fails with `Error::Issued`, which says to credit it instead; the model's hooks
refuse it, so every `update!`, `delete` and line `create` is covered. They check the row as it
is in the database, so a copy of the draft loaded before it was issued, as by another request,
is refused too, and a line never moves to another invoice. A line changed through the model is
priced again from its quantity, unit price and discount when the invoice is issued. Bulk query
updates and deletes skip model hooks, as they do for any model: leave the invoice tables to the
package.

## Numbers

```ini
INVOICES_NUMBER="INV-{year}-{number:5}"         # INV-2026-00001
INVOICES_CREDIT_NOTE_NUMBER="CN-{year}-{number:5}"
INVOICES_RESET=yearly                           # or never
```

A pattern has `{number}`, or `{number:5}` padded to five digits, and may have `{year}` and
`{month}` of the issue date; a series that starts again each year must have `{year}`, and two
series can't have patterns that only padding or punctuation tell apart, such as `INV-{number}`
and `INV/{number:5}`, as they'd give one number, or one PDF file name, twice. Each seller
organization counts on its own. Give the provider more series, such as one per shop:

```rust,no_run
use laravel_invoices::{Invoice, InvoicesServiceProvider, Reset, Series};

let provider = InvoicesServiceProvider::new()
    .series("pos", Series::new("POS-{number:6}").reset(Reset::Never));
let till = Invoice::make().series("pos");
```

Numbers have no gaps and no repeats on any number of servers: see [Run on many
servers](#run-on-many-servers).

## Paid and void

```rust,no_run
# async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
let paid = invoice.mark_paid().await?;     // issued to paid: InvoicePaid
# Ok(()) }
# async fn void(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
let void = invoice.void().await?;          // with INVOICES_ALLOW_VOID=true: unpaid, uncredited, to void
# Ok(()) }
```

Voiding is off by default. Some countries, France and Germany for example, correct an issued
invoice only with a credit note, so `void()` fails with `Error::NotAllowed`, which says to
[credit it](#credit-notes) instead. Where the law lets you void an unpaid invoice, turn it on:

```ini
INVOICES_ALLOW_VOID=true                        # or allow_void in InvoicesConfig
```

A void invoice keeps its number, so the series has no gap, and `InvoiceVoided` is dispatched.
Paying or voiding one twice fails with `Error::AlreadyPaid` or `Error::AlreadyVoided`, which a
webhook delivered twice takes as done: see [Refusals](#refusals).

## Credit notes

```rust,no_run
use laravel_invoices::prelude::*;

# async fn example(invoice: Invoice) -> laravel::Result<()> {
let lines = invoice.lines().get().await?;
let returned = invoice.credit().quantity(&lines[1], 1).notes("One returned").await?; // at its share
let goodwill = invoice
    .credit()
    .line(Line::new("Late delivery", Money::of("15.00", "EUR")?).tax(Tax::new("VAT", "20")))
    .await?;
let rest = invoice.credit().await?;        // everything left, to the cent
# Ok(()) }
```

A credit note is an `Invoice` of kind `CreditNote`, numbered in `credit_note`, with
`credited_invoice_id` naming its invoice; the invoice's `credited` grows by its total, and
`InvoiceCredited` is dispatched. A share of a line is its share of the line's amount, discount
and each tax, and the last share takes what's left, so crediting everything gives back the
invoice's totals exactly. An invoice is never credited more than its total, nor a line more than
its quantity, on any number of servers. A credit note names each line once and comes to more
than nothing, or it's refused with `Error::OverCredit`; charge for more with an invoice. Only
`invoice.credit()` issues one: `issue()` refuses a draft credit note made through the model, as
it wouldn't count against its invoice.

## Invoice an amount another system computed

When your shop's taxes come from elsewhere, such as Stripe Tax, give each line what its taxes
came to with `fixed_line`, and name the order with `source`, so its invoice comes to what was
charged to the cent and the order has one invoice:

```rust,no_run
use laravel_invoices::prelude::*;

# async fn example(order_id: i64, refund_id: i64, user: impl HasInvoices) -> laravel::Result<()> {
let sales_tax = || Tax::new("Sales tax", "8.875");
let invoice = Invoice::make()
    .buyer(&user)
    .source("shop_orders", order_id)   // the order's only invoice
    .fixed_line(Line::new("Hoodie", Money::of("40.00", "USD")?).tax(sales_tax()), [Money::of("3.55", "USD")?])
    .fixed_line(Line::new("Shipping", Money::of("5.00", "USD")?).tax(sales_tax()), [Money::of("0.44", "USD")?])
    .issue()
    .await?;                           // 48.99, as Stripe charged

// The hoodie refunded, later:
if let Some(invoice) = Invoice::of_source("shop_orders", order_id).await? {
    let credit_note = invoice
        .credit()
        .source("shop_refunds", refund_id)   // the refund's only credit note
        .fixed_line(Line::new("Hoodie", Money::of("40.00", "USD")?).tax(sales_tax()), [Money::of("3.55", "USD")?])
        .await?;
}
# Ok(()) }
```

A fixed line's taxes are given one for each of its taxes, in order, and kept as they are,
whatever `INVOICES_TAX_ROUNDING` says; its amount is its own, its quantity at its unit price
less its discount, and the invoice's totals and each rate's tax add those up. A tax in another
currency than its line, on the other side of zero, or one too many or too few, is refused with
`Error::InvalidLine`. A record named with `source` has one document, on any number of servers:
a second invoice of the order, or credit note of the refund, fails with `Error::AlreadyIssued`
naming the first, which a webhook delivered twice takes as done (see [Refusals](#refusals)).
`Invoice::of_source(table, id)` finds it. Give a refund's credit note the refund, not its order,
as one record names one document.

## Show, download and send it

```rust,no_run
# async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
let html = invoice.html().await?;              // a response; resources/views/vendor/invoices/invoice.html overrides it
let document = invoice.document().await?;      // what both templates show, every amount written out
# #[cfg(feature = "pdf")] {
let pdf = invoice.pdf().await?;                // resources/views/vendor/invoices/invoice.typ overrides it
let download = invoice.download().await?;      // INV-2026-00001.pdf, for a route of your own
# }
# Ok(()) }
```

The PDF is laid out in-process by [Typst](https://typst.app), with its fonts embedded, as
PDF/A-3u: no browser, no system fonts, the same bytes on every server. An issued invoice's PDF
is rendered once its transaction commits and kept on `INVOICES_DISK` (the default disk) under
`INVOICES_PATH/INV-2026-00001.pdf` (`invoices/{organization}/..` for an organization's), and
read from there ever after, so it never changes, even if the template does. One that wasn't
kept, as when the disk was down, is rendered on first use; `invoices:pdf` keeps every missing
one. A draft's PDF is titled `Draft invoice` and never kept. A file already at the path is used only
when it's this invoice's, byte for byte: one that isn't, as when a database restored from a
backup gives a number again, or staging shares the bucket, is never served or written over,
and the PDF fails with `Error::Config` naming the file.

Typst's fonts write Latin, Greek and Cyrillic, among others. A PDF/A shows no character its
fonts lack, so for names and lines in scripts they don't, such as Chinese, Japanese, Korean or
Thai, or with emoji, put
fonts that have them in `resources/fonts` (`.ttf`, `.otf` or `.ttc`, such as the Noto fonts):
Typst takes each character its own fonts lack from them. Without one, the PDF fails with
`Error::Render` naming the characters. Control characters other than newlines and tabs are left
out of what both templates show.

The package's route, `GET /invoices/{invoice}/download`, takes signed links only, such as one in
an email, and tells caches not to keep the PDF; your own pages that check who's signed in return
`invoice.download()`, as Cashier's `downloadInvoice` does:

```rust,no_run
use laravel::prelude::*;
use laravel::url;

# #[cfg(feature = "pdf")]
# fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
let link = url::temporary_signed_route(laravel_invoices::download, 7.days(), &invoice)?;
# Ok(()) }
# #[cfg(feature = "pdf")]
# mod page {
# use laravel::prelude::*;
# use laravel_invoices::HasInvoices;
# #[laravel::model::model] pub struct User { pub id: u64, pub name: String }
# impl HasInvoices for User {}
pub async fn download(Authenticated(user): Authenticated<User>, Params(id): Params<i64>) -> laravel::Result<laravel::http::Download> {
    user.invoices().find_or_fail(id).await?.download().await   // a 404 for another's
}
# }
```

Move the route if `/invoices` is yours, or turn it off:

```ini
INVOICES_DOWNLOAD_PATH="/billing/{invoice}/pdf"  # by default /invoices/{invoice}/download
INVOICES_DOWNLOAD_ROUTE=false                    # or no route: register your own
```

With it off, route the package's handler where you like, and the same signed links lead there.
It checks the signature itself, so it's never open without one, as invoice ids are a count
anyone can guess:

```rust,no_run
# #[cfg(feature = "pdf")] {
let app = laravel::Application::configure().with_routing(|routing, _| {
    routing.web(|route| {
        route.get("/account/invoices/{invoice}", laravel_invoices::download);
    });
});
# let _ = app; }
```

It ignores no query parameter, so a link with one added after signing, such as an email
service's `utm_source`, is refused even behind `ValidateSignature::ignore(["utm_source"])`. For
such links, route a handler of your own that returns `invoice.download()`.

`InvoiceMail` attaches the kept PDF from its disk when it's sent, so a queued email carries only
its path; its body is the `invoices::mail` view:

```rust,no_run
use laravel::mail;
use laravel_invoices::InvoiceMail;

# #[cfg(feature = "pdf")]
# async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
mail::to("billing@acme.example").queue(InvoiceMail::new(&invoice).await?).await?;
# Ok(()) }
```

Money is shown in `INVOICES_LOCALE` (`en`), through laravel-currency: `€4,341.60`, or
`4.341,60 €` in `de-DE`. The templates' labels and dates are English (`15 January 2027`);
override the views to translate them.

## Listen for events

| Event | When |
| --- | --- |
| `InvoiceIssued { invoice }` | An invoice or credit note was issued |
| `InvoicePaid { invoice }` | It was marked paid |
| `InvoiceVoided { invoice }` | It was voided |
| `InvoiceCredited { invoice, credit_note }` | A credit note was issued for it |

Each is dispatched in the transaction that made it so, and its listeners run once that commits.

```rust,no_run
use laravel::event::{Event, listener};
use laravel_invoices::InvoiceIssued;

#[listener]
pub async fn record_revenue(event: Event<InvoiceIssued>) -> laravel::Result<()> {
    println!("{} for {}", event.invoice.name(), event.invoice.total);
    Ok(())
}
```

## Refusals

Each refusal is an `Error` whose message says what to do next in code. A step done already,
`AlreadyIssued`, `AlreadyPaid` or `AlreadyVoided`, changed nothing, so a listener or a webhook
delivered twice takes it as done; `NotAllowed` is a real refusal, such as crediting a void
invoice. `InvoicesError`, in the prelude, checks which it is:

```rust,no_run
use laravel_invoices::prelude::*;

# async fn example(invoice: Invoice) -> laravel::Result<()> {
match invoice.mark_paid().await {
    Err(error) if error.is_already_paid() => {}   // the payment webhook came twice
    result => { result?; }
}
# Ok(()) }
```

Returned from a handler with `?`, a refusal answers `409` or `422`, and a request that expects
JSON gets a stable code, a message in plain words and the refusal's fields, as laravel-ticketing's
refusals do; the developer's message goes to the log:

```json
{ "error": "already_paid", "message": "INV-2026-00001 is paid already.", "invoice": "INV-2026-00001" }
```

## Invoice ticketing orders

With the `ticketing` feature, a paid [laravel-ticketing](https://github.com/riseno/laravel-ticketing)
0.2 order becomes an invoice line for line, its refunds credit notes, both to the cent of what
was charged and given back:

```rust,no_run
# #[cfg(feature = "ticketing")]
# async fn example(order: laravel_ticketing::Order, refund: laravel_ticketing::Refund, user: impl laravel_invoices::HasInvoices) -> laravel::Result<()> {
use laravel_invoices::Invoice;

let invoice = Invoice::for_order(&order).await?.buyer(&user).issue().await?;   // its total is the order's
let credit_note = invoice.credit_refund(&refund).await?;                       // its total is the refund's
# Ok(()) }
```

Each ticket or seat line, or each ticket line of a bundle, becomes an invoice line with its
promo discount and its taxes as checkout worked them out, and each fee the buyer paid a line
with its taxes; nothing is priced again. A refund's tax is shared over the lines' taxes, its
fees over the fees, and the rest over the tickets, so the credit note comes to the refund's
`amount` and `tax` exactly. A refund of tickets leaves out the fees that aren't refundable, and
money given back once every ticket went back, as `order.refund().amount(..)` may, is of the
fees those refunds kept. Tickets given back count against their line, so a credit of the line
after them gives back only the rest. An order has one invoice and a refund one credit note, on
any number of servers, so a listener of laravel-ticketing's `OrderPaid` or `RefundIssued`
delivered twice, or on two servers at once, fails the second time with `Error::AlreadyIssued`,
which it takes as done, and passes any other refusal on. A refund the gateway couldn't pay,
laravel-ticketing's `RefundFailed`, keeps its credit note, as the buyer is owed it still, so a
refund made again after it is credited only beyond that credit note: the same money again fails
with `Error::AlreadyIssued`, naming it, and the listener takes it as done. A guest's order is
made out to its email:

```rust,no_run
# #[cfg(feature = "ticketing")]
# mod listeners {
# #[laravel::model::model] pub struct User { pub id: i64, pub name: String, pub email: String }
# impl laravel_invoices::HasInvoices for User {}
use laravel::event::{Event, listener};
use laravel_invoices::prelude::*;
use laravel_ticketing::{Order, OrderPaid, Refund, RefundIssued};

#[listener]
pub async fn invoice_order(paid: Event<OrderPaid>) -> laravel::Result<()> {
    let order = Order::find_or_fail(paid.order_id).await?;
    let issued = async {
        let invoice = Invoice::for_order(&order).await?;
        match order.user_id {
            Some(id) => invoice.buyer(&User::find_or_fail(id).await?).issue().await,
            None => invoice.buyer(Party::new(order.email.clone().unwrap_or_default())).issue().await,
        }
    };
    match issued.await {
        Err(error) if error.is_already_issued() => Ok(()),   // delivered twice: done
        result => result.map(drop),
    }
}

#[listener]
pub async fn credit_refund(issued: Event<RefundIssued>) -> laravel::Result<()> {
    let refund = Refund::find_or_fail(issued.refund_id).await?;
    let order = Order::find_or_fail(refund.order_id).await?;
    let Some(invoice) = Invoice::of_order(&order).await? else {
        return Err(laravel::Error::msg(format!("order {} has no invoice to credit", order.id)));
    };
    match invoice.credit_refund(&refund).await {
        Err(error) if error.is_already_issued() => Ok(()),
        result => result.map(drop),
    }
}
# }
```

## Run on many servers

The database is the only thing servers share, and the numbers are its:

- Each series has a counter row per seller organization and period (the year, or none) in
  `invoice_counters`. Issuing takes the next number with one conditional update of that row,
  `UPDATE invoice_counters SET number = number + 1 WHERE series = ? AND organization_id = ? AND
  period = ?`, read back in the issuing transaction. The row stays locked until the transaction
  ends, so servers issuing in one series take turns, and a transaction that rolls back, such as
  a checkout that failed after its invoice was issued, gives its number back. Before its
  transaction, an issue makes its series' row for the period if there's none, in a transaction
  of its own, so servers issuing the first number of a year at once take turns on it too, where
  each inserting it would deadlock on MySQL; inside a transaction of yours, the issue inserts it,
  and a server that loses that race takes the next number. No process lock, no cache lock, no
  `MAX(number) + 1`; a unique index on the counter and the number backs it up.
- Issuing is one guarded transition, `UPDATE invoices SET status = 'issued' WHERE id = ? AND
  status = 'draft'`, so a draft issued on two servers at once is issued once.
- An issue date never goes back in a series: a server whose clock is behind dates its invoice
  the series' last issue date.
- A credit takes the invoice's row first, so credits of one invoice take turns.
- A write to a draft through the model takes the draft's row first, so it waits for an issue in
  flight and is refused once that commits. Inside a transaction of yours the row stays taken
  until the end; outside one, an issue that starts and commits between the check and the write,
  within one round trip, isn't seen: wrap edits of a draft that may be issued at the same time in
  `db::transaction`.

The test suite issues 200 invoices from ten servers at once in one series, with one in seven
rolled back, on SQLite, PostgreSQL 16 and MySQL 8.4: the numbers are 1 to 171, each once.

## Test your application

`laravel_invoices::testing` reads back what was issued, from the database, on any instance:

```rust,no_run
use laravel_currency::Money;
use laravel_invoices::testing;

# async fn test() -> laravel::Result<()> {
testing::assert_issued(|invoice| invoice.total == Money::of("288.00", "EUR").unwrap()).await;
testing::assert_issued_times(1).await;
let issued = testing::issued().await?;     // in the order they were issued
# Ok(()) }
```

`laravel::event::fake()` records `InvoiceIssued` and the rest. Fake the disk the PDFs are kept
on, `INVOICES_DISK` or the default disk, in every test that issues, before it issues:
`let _pdfs = laravel::storage::fake("local")?;`. Otherwise each issue keeps its PDF on the real
disk, the test's rolled-back database gives the next run the same number, and its PDF meets the
last run's file, which is another document's, so `pdf()` and the download fail with
`Error::Config`. The same goes for `migrate:fresh` in development: clear `INVOICES_PATH` on the
disk with it.

## E-invoicing

Not built yet; the seam is there for EN 16931 (and Factur-X/ZUGFeRD, XRechnung and Peppol,
which build on it). Parties keep their country, tax ID and address apart; lines keep quantity,
unit, net, discount and each tax; the invoice keeps one `TaxTotal` per rate, its dates, its
currency and the invoice a credit note corrects. Typst writes PDF/A-3 and attaches files
(`pdf.attach`), as Factur-X needs: a later step adds the CII XML, generated from these, attached
to the same PDF. It will need VAT category codes (standard, zero-rated, exempt, reverse charge)
and exemption reasons on taxes, UN/ECE unit codes, and the seller's legal registration.

## What isn't supported yet

- E-invoicing, above; VAT categories, reverse charge and exemption reasons are notes for now,
  beside a rate of `"0"`.
- Taxes on taxes (Quebec's), and discounts or charges on the whole invoice rather than a line.
- Translated labels and dates in the templates (override the views).
- Quotes and pro formas, laravel-ticketing's quotes among them: a draft is a quote until it's
  issued.
- Bulk query updates and deletes of `invoices` and `invoice_lines` skip model hooks, so they
  could change or delete an issued invoice; the package never makes one.
- A line's description, a party's details and notes have no length limit: a PDF of a very long
  one takes longer to lay out (a 200,000-character description takes about 4 seconds in a debug
  build). Check what buyers type before it reaches an invoice.
- The PDF is kept after the commit, in memory: a crash in between leaves it to be rendered on
  first use or by `invoices:pdf`.
