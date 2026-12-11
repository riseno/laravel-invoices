# API sketch

Written before the code, as the owner's rule 1 asks: the public API on one screen, the concepts
it has and the ones it leaves out, and why. The README and `docs/api.md` describe what shipped;
the sketch is kept as the design, with its code updated where the security review and the dogfood
test changed it: `credit().quantity(&line, n)` takes one of `invoice.lines()`, `void()` is off
unless `INVOICES_ALLOW_VOID=true`, `html()` returns a response, and `Error::Transition` is
`AlreadyIssued`, `AlreadyPaid`, `AlreadyVoided` and `NotAllowed`.

## The whole package in one screen

```rust,ignore
use laravel_invoices::prelude::*;

// Setup: src/app.rs and src/models/user.rs
providers.add(InvoicesServiceProvider::new());          // seller from INVOICES_SELLER_*
impl HasInvoices for User {}                             // its name and email columns, or override

// Issue: the common case is one statement
let invoice = Invoice::make()
    .buyer(&user)
    .line(Line::new("Consulting", Money::of("1200.00", "EUR")?).quantity(3).unit("hour").tax(Tax::new("VAT", "20")))
    .due_in(30)
    .issue()
    .await?;                                              // INV-2026-00001, gap-free on any number of servers

invoice.number;                                           // Some("INV-2026-00001")
invoice.total;                                            // 4,320.00 EUR
invoice.taxes;                                            // one TaxTotal per rate: VAT 20% of 3,600.00 is 720.00

// Drafts are edited; issued invoices never change
let draft = Invoice::make().buyer(Party::new("Acme SARL").country("FR").tax_id("FR12345678901")).save().await?;
draft.add_line(Line::new("Hosting", Money::of("20.00", "EUR")?).discount_percent("10")).await?;
let invoice = draft.issue().await?;
update!(invoice { notes: "changed" }).await;              // Err(Error::Issued { .. }): credit it instead

// After issue
invoice.mark_paid().await?;                               // InvoicePaid
invoice.void().await?;                                    // InvoiceVoided, unpaid only, with INVOICES_ALLOW_VOID=true; the number stays used
let credit = invoice.credit().await?;                     // everything left, CN-2026-00001: InvoiceCredited
let first = &invoice.lines().get().await?[0];
let credit = invoice.credit().quantity(first, 2).notes("Two returned").await?;   // 2 of that line, at its share
let credit = invoice.credit().line(Line::new("Goodwill", Money::of("10.00", "EUR")?).tax(vat)).await?;

// Output
let html = invoice.html().await?;                         // a response from the view `invoices::invoice`, overridable
let pdf = invoice.pdf().await?;                           // Typst, stored on INVOICES_DISK at issue, then read
return invoice.download().await;                          // a Download for your own routes, as Cashier's
let link = url::temporary_signed_route(laravel_invoices::download, 7.days(), &invoice)?;
mail::to(&user).send(InvoiceMail::new(&invoice).await?).await?;   // the stored PDF attached

// Buyers
user.invoices().get().await?;

// Tests
let issued = laravel_invoices::testing::issued().await?;
laravel_invoices::testing::assert_issued(|invoice| invoice.total == Money::of("4320.00", "EUR").unwrap()).await;
```

## Concepts, and only these

| Concept | What it is |
| --- | --- |
| `Invoice` | A model: an invoice or a credit note (`kind`), a draft until issued, then `issued`, `paid` or `void` |
| `InvoiceLine` | A model: a stored line, with what it comes to after issue |
| `Line`, `Tax` | Values you add: a description, a quantity, a unit price, a discount, a unit and taxes |
| `Party` | A seller's or buyer's details, kept on the invoice as they were at issue |
| `HasInvoices` | A trait for the models invoices are made out to, as Cashier's `Billable` |
| `Series` | How a kind of document is numbered: a pattern and a reset, per seller organization |
| `TaxTotal` | One rate's base and tax: an invoice's `taxes` |
| `InvoiceMail` | A mailable with the PDF attached |
| Events | `InvoiceIssued`, `InvoicePaid`, `InvoiceVoided`, `InvoiceCredited` |

## Names, and why

- **`Invoice::make()`**, not `Invoice::create()`: `#[model]` gives every model a `create()`, the
  row's own insert, so the fluent builder can't have the name. `make` is laraveldaily's
  (`Invoice::make()->buyer(..)->addItem(..)`), and Laravel's word for building before saving.
  `save()` keeps a draft; `issue()` keeps and issues it in one transaction.
- **`line`, `buyer`, `seller`, `due_in`, `notes`, `issue`, `mark_paid`, `void`, `credit`,
  `download`**: Laravel's and Cashier's words. `credit()` makes a credit note, the legal name of
  the correcting document.
- **`Tax::new("VAT", "20")`** is added to the price; `.inclusive()` is a price that includes it,
  as laravel-ticketing's `TaxRate.inclusive` says. Percent is decimal text, as Money takes it.
- **`quantity(3)`, `quantity("1.5")`**: anything laravel-currency's `IntoNumeric` takes.

## Money and rounding

- Everything is laravel-currency's `Money`, and every rounding names its `Rounding`.
- `INVOICES_TAX_ROUNDING=total` (default) works out each rate's tax once, on the sum of the lines
  at that rate, as EN 16931 does (BR-CO-17) and as Germany and France expect; `line` rounds each
  line's tax and adds them up, as US sales tax and laravel-ticketing do. `INVOICES_ROUNDING`
  (default `half_up`, commercial rounding) is the mode.
- With `total`, each rate's tax is shared back over its lines by largest remainder, so the
  lines' taxes add up to the invoice's to the cent.
- A credit note of an invoice's lines takes their share of each line's amounts, and the last
  share takes what's left, so crediting everything gives back exactly the invoice's totals.

## Numbering across servers

- A counter row per series, seller organization and period (`2026`, or none for a series that
  never resets) in `invoice_counters`.
- Issuing is one transaction: the guarded transition (`UPDATE invoices SET status = 'issued'
  WHERE id = ? AND status = 'draft'`), the totals, then the number:
  `UPDATE invoice_counters SET number = number + 1 WHERE series = ? AND organization_id = ? AND
  period = ?`, read back in the same transaction. The row lock that update takes holds every other
  issuer of that series until the commit, and a rollback gives the number back, so numbers have
  no gaps and no repeats. The first issue of a period inserts the row at 1, in a savepoint, and a
  server that loses that race takes the next number after it.
- No process lock, cache lock or `MAX(number) + 1`. A unique index on `(series,
  organization_id, period, sequence)` backs it up.

## Not in the API, on purpose

- **E-invoicing** (EN 16931 XML, Factur-X/ZUGFeRD, Peppol): the seam is there. Parties keep
  country, tax ID and structured address; lines keep quantity, unit, net and per-line taxes; the
  invoice keeps one `TaxTotal` per rate. The PDF is Typst, which writes PDF/A-3 with attached
  files, as Factur-X needs.
- **Quotes and pro formas**: no API (a quote isn't a sale, and issuing one would take an invoice number).
- **Payments**: `mark_paid` records one; charging is laravel-ticketing's or Cashier's.
- **Translations** of the template's labels: override the views.
- **Compound taxes** (a tax on a tax), document-level discounts and charges.
