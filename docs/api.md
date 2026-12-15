# API reference

Every public item of `laravel-invoices`, its settings, events, errors, routes, commands and
tables. The README shows them at work; each item's doc comment has an example.
`use laravel_invoices::prelude::*;` brings in `Error`, `HasInvoices`, `Invoice`, `InvoiceKind`,
`InvoiceLine`, `InvoiceMail` (feature `pdf`), `InvoiceStatus`, `InvoicesError`,
`InvoicesServiceProvider`, `Line`, `Party` and `Tax`, with laravel-currency's `Money`, `Currency`
and `Rounding`. laravel-currency's provider isn't needed.

- [Invoice](#invoice)
- [Making one](#making-one)
- [Lines and taxes](#lines-and-taxes)
- [Credit notes](#credit-notes)
- [Parties](#parties)
- [Numbering](#numbering)
- [Output](#output)
- [laravel-ticketing](#laravel-ticketing)
- [Events](#events)
- [Testing](#testing)
- [Service provider, settings, route and command](#service-provider-settings-route-and-command)
- [Errors](#errors)
- [Tables](#tables)
- [Features](#features)

## Invoice

`Invoice`, a model on `invoices`, is an invoice or a credit note. `#[non_exhaustive]`: read it,
make it with `Invoice::make()`.

| Field | Type | |
| --- | --- | --- |
| `id` | `i64` | |
| `kind` | `InvoiceKind` | `Invoice` or `CreditNote` |
| `status` | `InvoiceStatus` | `Draft`, `Issued`, `Paid`, `Void` |
| `series` | `String` | `invoice`, `credit_note`, or one the provider was given |
| `number` | `Option<String>` | `INV-2026-00001`, from issue |
| `sequence` | `Option<i64>` | Its place in its series' period, from issue |
| `organization_id` | `Option<i64>` | The seller organization it's numbered for |
| `credited_invoice_id` | `Option<i64>` | For a credit note, the invoice it corrects |
| `seller`, `buyer` | `Party` | As they were when it was made (JSON columns) |
| `buyer_type`, `buyer_id` | `Option<String>`, `Option<i64>` | The model it's made out to, by table and key |
| `source_type`, `source_id` | `Option<String>`, `Option<i64>` | The record it was made for, as `source(table, id)` named it, its only document: such as `shop_orders` and the order's id, or with the `ticketing` feature `ticketing_orders`, or for a refund's credit note `ticketing_refunds` and the refund's |
| `issue_date`, `supply_date`, `due_date` | `Option<Date>` | |
| `due_days` | `Option<i64>` | For a draft without a due date: days from issue |
| `notes`, `payment_terms` | `Option<String>` | |
| `subtotal`, `tax`, `total` | `Money` | The lines' net, their taxes, both |
| `credited` | `Money` | What its credit notes gave back |
| `taxes` | `Json<Vec<TaxTotal>>` | One per rate, in the order lines name them |
| `issued_at`, `paid_at`, `voided_at` | `Option<Timestamp>` | |
| `created_at`, `updated_at` | `Timestamp` | |

`counter_id`, `pdf_disk` and `pdf_path` are kept out of its JSON.

| Method | Returns | |
| --- | --- | --- |
| `Invoice::make()` | `PendingInvoice` | See [Making one](#making-one) |
| `name()` | `String` | Its number, or `Draft 12` |
| `currency()` | `Currency` | |
| `is_draft()` | `bool` | |
| `creditable()` | `Result<Money, laravel_currency::Error>` | `total` less `credited` |
| `lines()` | query of `InvoiceLine` | In the order they were added, as the invoice numbers them |
| `add_line(Line)` | `InvoiceLine` | A draft's only; prices the draft again |
| `issue()` | `Invoice` | A draft invoice: priced again from its lines, its PDF rendered (feature `pdf`; `Error::Render` before a number is taken, for one that can't be), numbered, issued, `InvoiceIssued`; its PDF kept after the commit. `Error::AlreadyIssued` once it is. A draft credit note is `credit()`'s to issue |
| `mark_paid()` | `Invoice` | Issued to paid, `InvoicePaid`; `Error::AlreadyPaid` once it is |
| `void()` | `Invoice` | With `INVOICES_ALLOW_VOID=true`: an issued, unpaid, uncredited invoice to void, `InvoiceVoided`; `Error::AlreadyVoided` once it is |
| `credit()` | `CreditNote` | See [Credit notes](#credit-notes) |
| `credited_invoice()` | `Option<Invoice>` | For a credit note |
| `credit_notes()` | query of `Invoice` | Its credit notes, oldest first |
| `Invoice::of_source(table, id)` | `Option<Invoice>` | The invoice or credit note made for that record, as `source(table, id)` named it |
| `document()` | `Document` | What its templates show |
| `html()` | `laravel::view::Html` | The `invoices::invoice` view: a response, or `.into_string()` |
| `pdf()` | `Vec<u8>` | Feature `pdf`: the kept PDF, kept now if it wasn't; a draft's rendered each time |
| `download()` | `Download` | Feature `pdf`: `INV-2026-00001.pdf`, `Cache-Control: private, no-store` |

A write through the model to an issued invoice, or to a line of one, (`update!`, `delete`,
`InvoiceLine::create`) fails with `Error::Issued`, checked on the row in the database, under its
lock, so a copy loaded while it was a draft is refused too; a draft's `status`, `number`,
`sequence`, `issued_at` and `kind` are `issue()`'s to set, and `Invoice::create()` makes drafts
only. A line's `invoice_id`, `fixed` and `credits_line_id`, and a fixed line, don't change
through the model (`Error::InvalidLine`). `issue()` records `credited`, `paid_at`, `voided_at`
and the kept PDF itself, whatever the draft's row says. Bulk query writes skip model hooks.

## Making one

`PendingInvoice`, from `Invoice::make()`:

| Method | |
| --- | --- |
| `buyer(&model)`, `buyer(Party)` | Anything `IntoBuyer`: a model that `HasInvoices`, or a `Party` |
| `seller(Party)`, `seller(&organization)` | Anything `IntoSeller`; an organization with the `organization` feature, which also numbers it apart, and whose settings that can't be a seller's details fail `save()` and `issue()` with `Error::Config` |
| `organization(id)` | Number it for a seller organization of your own |
| `line(Line)`, `lines(lines)` | In order |
| `fixed_line(Line, taxes)` | A line whose taxes were worked out elsewhere, such as by Stripe Tax: one `Money` for each of its taxes, in order, kept whatever `INVOICES_TAX_ROUNDING` says; its amount is its own. `Error::InvalidLine` for a tax too many or too few, in another currency, or on the other side of zero |
| `source(table, id)` | The record it's made for, such as `("shop_orders", order.id)`: its only document, so a second fails `save()` and `issue()` with `Error::AlreadyIssued` naming the first, on any number of servers |
| `currency(Currency)` | For a draft without lines; otherwise its lines' |
| `series(name)` | One the provider was given |
| `supplied_on(Date)` | Shown when it isn't the issue date |
| `due_in(days)`, `due_on(Date)` | Else `INVOICES_DUE_DAYS` after issue |
| `notes(text)`, `payment_terms(text)` | |
| `save()` | A draft, priced |
| `issue()` | Saved and issued in one transaction |

## Lines and taxes

`Line { description, quantity, unit, unit_price, discount, discount_percent, taxes }`, a value:
`Line::new(description, unit_price)`, `.quantity(n)`, `.unit(text)`, `.discount(Money)`,
`.discount_percent(n)`, `.tax(Tax)` (again for another), `.check()`. Quantities and percents
take a `Number`: an integer, decimal text such as `"1.5"`, or a `Decimal`; a float doesn't
compile. `check()` refuses a price below zero and a discount below nothing or past what the line
comes to; a line that takes off has a negative quantity and no discount (a discount of nothing
is none). An exempt or zero-rated line has `Tax::new("VAT", "0")`, so it has a `TaxTotal`.

`Tax { name, percent, inclusive }`: `Tax::new(name, percent)`, added to the price;
`.inclusive()`, in it; `.label()`, `VAT 20%`. Several taxes on a line are each a percent of the
same price, without the taxes it includes.

`InvoiceLine`, a model on `invoice_lines`: `invoice_id`, `description`, `quantity` (text),
`unit`, `unit_price`, `discount` (money, zero for none), `discount_percent`, `amount` (quantity
at unit price, less discount: net, or gross when its taxes are inclusive), `net`, `tax`, `total`,
`taxes` (`Json<Vec<LineTax>>`: `name`, `percent`, `inclusive`, `amount`), `fixed` (its amounts
were given, not worked out), `credits_line_id`; `to_line()`.

`TaxTotal { name, percent, inclusive, base, amount }`, `.label()`.

| `INVOICES_TAX_ROUNDING` | |
| --- | --- |
| `total` (default) | Each rate's tax rounded once on the sum of its lines' exact taxes (EN 16931 BR-CO-17), shared back over the lines by largest remainder |
| `line` | Each line's tax rounded, then added up |

`INVOICES_ROUNDING` is the mode, laravel-currency's `Rounding` in snake case (`half_up`,
`half_even`, `up`, `down`, `ceiling`, `floor`, `half_down`, `half_ceiling`, `half_floor`,
`unnecessary`). A line's amount is its quantity at its unit price, rounded, less its discount; a
percent discount is rounded from the exact amount.

## Credit notes

`CreditNote`, from `invoice.credit()` on an issued or paid invoice; awaited, it's the issued
credit note, an `Invoice` of kind `CreditNote` in the `credit_note` series.

| Method | |
| --- | --- |
| (nothing) | Everything left of every line |
| `quantity(&line, n)` | `n` of `line`, one of `invoice.lines()`: its share of the line's amount, discount and taxes; the last share takes what's left |
| `line(Line)` | A line of its own, priced as an invoice's |
| `fixed_line(Line, taxes)` | A line of its own with its taxes as given, as `PendingInvoice::fixed_line` |
| `source(table, id)` | The record it's made for, such as a refund: a second credit note of it fails with `Error::AlreadyIssued` naming the first |
| `notes(text)` | |

Refused with `Error::OverCredit` past the invoice's total or a line's quantity, for nothing or
less of a line, a line of another invoice or a line named twice, and for a credit note that
comes to nothing or less; with `Error::NotAllowed` for a draft, a void invoice or a credit note.

## Parties

`Party { name, address, city, postcode, region, country, tax_id, email }`: `Party::new(name)`,
`.address(line)` (again for the next), `.city`, `.postcode`, `.region`, `.country` (kept in
capitals), `.tax_id`, `.email`.

`HasInvoices` (for a model keyed by `i64` or `u64`, `BuyerKey`): `billing_details()` (default:
the `name` and `email` columns), `invoices()` (a query, oldest first; `.find_or_fail(id)` is one
of theirs or a `404`, as Cashier's `findInvoiceOrFail`).

`IntoSeller::into_seller()` gives `Result<(Party, Option<i64>), Error>`. A laravel-organization
`Organization`'s details are its `settings.invoices` object: `address` (a street line or a list
of them), `city`, `postcode`, `region`, `country` (ISO 3166 alpha-2), `tax_id`, `email`, each
text or `null`, and `name` in place of the organization's. Another key, another type or a
`country` that isn't a code is `Error::Config` naming it, such as `settings.invoices.address`.

## Numbering

`Series { pattern, reset }`: `Series::new(pattern)`, `.reset(Reset::Yearly | Reset::Never)`,
`.format(date, number)`. Pattern parts: `{number}`, `{number:N}` (zero-padded, 1 to 12),
`{year}`, `{month}`. A yearly series needs `{year}`.

Each document takes the next number of its series, per seller organization (`organization_id`,
or none) and period (the issue year, or none), from `invoice_counters`, by a conditional update
in the issuing transaction. The issue date is today in `INVOICES_TIMEZONE`, or the series' last
issue date when that's later.

## Output

`Document`, `Serialize`, what the templates get (`invoice` in the view, `invoice.json` in the
PDF): `title` (`Invoice`, `Credit note`, or `Draft invoice`, `Draft credit note`), `number`,
`draft`, `status`, `issue_date`,
`supply_date` (when it isn't the issue date), `due_date` (written out: `11 December 2026`),
`credits` (the corrected invoice's number), `seller` and `buyer` (`PartyLines`: `name`,
`address` lines with the postcode and city and the country, `tax_id`, `email`), `lines`
(`DocumentLine`: `number`, `description`, `quantity`, `unit`, `unit_price`, `discount`
(`-10%` or an amount), `amount`, `taxes` (labels)), `taxes` (`DocumentTax`: `label`, `base`,
`amount`), `subtotal`, `tax`, `total`, `currency`, `notes`, `payment_terms`. Money is written in
`INVOICES_LOCALE`; dates and labels are English.

| Template | Package's | Override |
| --- | --- | --- |
| HTML | `resources/views/invoice.html` (`invoices::invoice`) | `resources/views/vendor/invoices/invoice.html` |
| PDF | `resources/pdf/invoice.typ` (Typst) | `resources/views/vendor/invoices/invoice.typ` |
| Email | `resources/views/mail.html` (`invoices::mail`) | `resources/views/vendor/invoices/mail.html` |

The PDF is PDF/A-3u, A4, with Typst's embedded fonts, its identifier the invoice's number and its
date the issue date, so the same invoice renders to the same bytes. `issue()` renders it first,
inside its transaction and before the number is taken, so one that can't be made isn't issued;
kept at
`{INVOICES_PATH}/{number}.pdf`, or `{INVOICES_PATH}/{organization_id}/{number}.pdf`, on
`INVOICES_DISK`; a file already there is used when it's this invoice's, byte for byte, and never
written over: another document's fails with `Error::Config` naming it.

Fonts: Typst's embedded fonts, then the application's in `resources/fonts` (`.ttf`, `.otf`,
`.ttc`, by file name) for each character Typst's lack. A character no font has fails the PDF
with `Error::Render` naming it. The `Document`'s text has no control characters but newlines and
tabs.

`InvoiceMail { invoice: Document, pdf: Attachment }` (feature `pdf`): `InvoiceMail::new(&invoice)`
keeps the PDF first if it isn't; subject `Invoice INV-2026-00001 from {seller}`, on one line.

## laravel-ticketing

Feature `ticketing`, on laravel-ticketing 0.2.

| Item | |
| --- | --- |
| `Invoice::for_order(&order)` | A `PendingInvoice` of a paid, refunding or refunded order: each ticket or seat line (a bundle's ticket lines, as `Bundle: Ticket type`) with its discount and taxes, each fee the buyer paid with its taxes, all `fixed`, with the order as its source; refused for an unpaid order and one whose lines don't add up to its total, and with `Error::AlreadyIssued` for one invoiced already, from `for_order` or its `issue()`, on any number of servers |
| `Invoice::of_order(&order)` | `Option<Invoice>`: the invoice made for it |
| `invoice.credit_refund(&refund)` | A credit note of exactly `refund.amount` and `refund.tax`: the tax shared over the lines' taxes, the fees over the fees, the rest over the tickets, by largest remainder, of the lines the refund is of: for tickets, all but the fees that aren't refundable; for money alone, every line, or once every ticket went back before it, the fees those kept; a part none of those lines can take, over every line of its kind. Tickets as how many went back, counted against their line; fees and money alone as one of their share. The refund is its source: a second for it fails with `Error::AlreadyIssued`, on any number of servers; one of another order's refunds with `Error::NotAllowed`. A failed refund's credit note stands, so a refund after it gives back only what goes beyond that credit note, and fails with `Error::AlreadyIssued` naming it when nothing does |

## Events

| Event | Fields |
| --- | --- |
| `InvoiceIssued` | `invoice` |
| `InvoicePaid` | `invoice` |
| `InvoiceVoided` | `invoice` |
| `InvoiceCredited` | `invoice` (with its new `credited`), `credit_note` |

All `#[non_exhaustive]`, dispatched inside the transaction, so listeners run after it commits.

## Testing

`laravel_invoices::testing`: `issued()` (every issued, paid and void document, in issue order),
`assert_issued(predicate)`, `assert_issued_times(n)`, `assert_nothing_issued()`. They read the
database, so they see what any instance committed.

## Service provider, settings, route and command

`InvoicesServiceProvider::new()`, `.series(name, Series)`. It registers the migration, the
`invoices` view namespace, the series, the JSON rendering of refusals, and with `pdf` the route
and the command. An `INVOICES_RESET`, `INVOICES_TAX_ROUNDING` or `INVOICES_ROUNDING` that isn't
one stops the application as its environment is read, naming it and what to give. Booting fails
with `Error::Config` naming the setting for a pattern that could repeat a number, two series
that only padding or punctuation tell apart, an `INVOICES_TIMEZONE` that isn't one,
`INVOICES_DUE_DAYS` outside 0 to 3650, an `INVOICES_DOWNLOAD_PATH` without `{invoice}` while
the route is on, an `INVOICES_DISK` that isn't a disk, an `INVOICES_PATH` with `..`, a backslash
or a control character, an `INVOICES_LOCALE` that isn't a language tag, and an
`INVOICES_SELLER_COUNTRY` that isn't an ISO 3166 alpha-2 code. A disk's own settings, such as a
read-through disk that reads through itself, are checked when an invoice is issued, as
resolving one at boot would stop tests faking it.

| Variable | Default | `InvoicesConfig` field |
| --- | --- | --- |
| `INVOICES_SELLER_NAME` | | `seller_name` |
| `INVOICES_SELLER_ADDRESS` | | `seller_address`: lines separated by `\|` |
| `INVOICES_SELLER_CITY`, `_POSTCODE`, `_REGION`, `_COUNTRY`, `_TAX_ID`, `_EMAIL` | | `seller_city`... |
| `INVOICES_NUMBER` | `INV-{year}-{number:5}` | `number` |
| `INVOICES_CREDIT_NOTE_NUMBER` | `CN-{year}-{number:5}` | `credit_note_number` |
| `INVOICES_RESET` | `yearly` | `reset`: `Reset::Yearly` or `Reset::Never`, for both |
| `INVOICES_TAX_ROUNDING` | `total` | `tax_rounding`: `TaxRounding::Total` or `TaxRounding::Line` |
| `INVOICES_ROUNDING` | `half_up` | `rounding`: laravel-currency's `Rounding` |
| `INVOICES_DUE_DAYS` | `30` | `due_days` |
| `INVOICES_ALLOW_VOID` | `false` | `allow_void`: whether `void()` may cancel an unpaid invoice |
| `INVOICES_TIMEZONE` | `UTC` | `timezone` |
| `INVOICES_LOCALE` | `en` | `locale` |
| `INVOICES_DISK` | the default disk | `disk` |
| `INVOICES_PATH` | `invoices` | `path` |
| `INVOICES_DOWNLOAD_PATH` | `/invoices/{invoice}/download` | `download_path` |
| `INVOICES_DOWNLOAD_ROUTE` | `true` | `download_route`: `false` registers no route |

| Route (feature `pdf`) | |
| --- | --- |
| `GET /invoices/{invoice}/download`, or `INVOICES_DOWNLOAD_PATH` | `laravel_invoices::download(invoice, request)`: the PDF, with `Cache-Control: private, no-store`, behind `ValidateSignature`; the handler checks the signature itself too, ignoring no query parameter (403 without a valid, unexpired signature, wherever it's routed); none with `INVOICES_DOWNLOAD_ROUTE=false`, for an application to route the handler itself |

| Command (feature `pdf`) | |
| --- | --- |
| `invoices:pdf` (`PdfCommand`) | Keeps the PDF of every issued document that has none; fails, naming them, if any can't be, until the disk, the template or the fonts are fixed |

## Errors

`Error`, `#[non_exhaustive]`; `Error::from_laravel(&error)` gets it out of a `laravel::Error`.
Its `Display` is the developer's, saying what to do in code; `message()` says it in plain words,
and `code()` is the variant in snake case. A request that expects JSON gets, for a `4xx`,
`{"message": message(), "error": code(), ..fields}` (no field holds code), and the developer's
message is logged at `debug`. `InvoicesError`, implemented for `laravel::Error`, checks each:
`is_issued()`, `is_already_issued()`, `is_already_paid()`, `is_already_voided()`,
`is_not_allowed()`, `is_incomplete()`, `is_invalid_line()`, `is_over_credit()`, `is_config()`,
`is_render()`, `is_money()`.

| Variant | Status | When |
| --- | --- | --- |
| `Issued { invoice }` | 409 | A change to an issued invoice or a line of it |
| `AlreadyIssued { invoice }` | 409 | Done already, nothing changed: a draft issued twice, a second invoice or credit note of a `source`, such as an order's or a refund's made again, or a refund of what a failed refund's credit note gave back (`invoice`, the first's number; `The invoice of shop_orders 5` when it can't be read) |
| `AlreadyPaid { invoice }` | 409 | Done already: marked paid twice |
| `AlreadyVoided { invoice }` | 409 | Done already: voided twice |
| `NotAllowed { invoice, action, message, hint }` | 409 | A step it can't take from where it is: voided while `INVOICES_ALLOW_VOID` is off, when paid or credited, paid or credited when void, a draft paid or credited, a credit note voided, credited or issued through the model; `hint` is the developer's, and never in JSON |
| `Incomplete { invoice, message, hint }` | 422 | Issued without lines, a buyer or a seller; saved without a line or a currency; an unpaid order |
| `InvalidLine { line, message }` | 422 | A quantity, percent, discount or currency an invoice can't take, or a fixed line's taxes that aren't one for each of its taxes, in its currency and on its side of zero |
| `OverCredit { invoice, message }` | 422 | More than is left of the invoice or a line, nothing of a line, or a line it doesn't have |
| `Config { setting, message }` | 500 | A setting, a pattern, a series, a disk or an organization's `settings.invoices` that isn't one; another document's file at a PDF's path |
| `Render { message }` | 500 | The PDF template didn't compile: Typst's errors with line and column, or the characters no font has |
| `Money(laravel_currency::Error)` | 422 | laravel-currency refused an amount |

## Tables

- `invoices`: the fields above; unique `(counter_id, sequence)` and `(source_type, source_id)`;
  indexes on `(buyer_type, buyer_id)`, `(organization_id, status)`.
- `invoice_lines`: the fields above, `invoice_id` cascading.
- `invoice_counters`: `series`, `organization_id` (0 for none), `period`, `number`,
  `last_issued_on`; unique `(series, organization_id, period)`.

Migration `0001_01_02_000001_create_invoices_tables`.

## Features

| Feature | Default | |
| --- | --- | --- |
| `pdf` | on | Typst PDFs, the download route, `InvoiceMail`, `invoices:pdf` |
| `organization` | | laravel-organization's `Organization` as a seller |
| `ticketing` | | laravel-ticketing orders and refunds |

The crate needs a laravel database driver to build, which applications pick
(`laravel-rust/database-postgres` and the others).
