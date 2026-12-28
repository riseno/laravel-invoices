# Changelog

## 0.4.0

Released on 2026-12-28.

- Laravel Rust 0.7.0 support (`laravel-rust =0.7.0`), with laravel-currency 0.4 and, for the features, laravel-organization 0.6 and laravel-ticketing 0.5. 0.3 is for laravel-rust 0.5. No forced changes to the public API.

Upgrading: no migrations.

## 0.3.0

Released on 2026-12-23.

- Laravel Rust 0.5.0 support (`laravel-rust =0.5.0`), with laravel-currency 0.3, laravel-organization 0.5 and laravel-ticketing 0.4 for their features. 0.2 is for laravel-rust 0.4. No forced changes to the public API.
- Writes outside a transaction, which Laravel 0.5 now runs again after a dropped connection: the status changes (paid, void), the PDF record and the counter update are guarded by the status or a null `pdf_path` in their filter, so a repeat changes no row and a counter row is only ever made with `insert_or_ignore` on a checked name; the drafts and issues run in transactions.

Upgrading: no migrations.

## 0.2.0

Released on 2026-12-20. Support for Laravel Rust 0.4.0, laravel-currency 0.2 and, for the features,
laravel-organization 0.3 and laravel-ticketing 0.3. 0.1 is for Laravel Rust 0.3. No migrations and
no public API changed.

- Needs `laravel-rust` `=0.4.0`. SQLite's transactions now start with `BEGIN IMMEDIATE`, and the
  distributed tests pass on it. A source's invoice still inserts in a savepoint, which PostgreSQL
  needs to go on after a unique violation; only its note about SQLite, which wanted the write
  before any read on 0.3, is gone.
- A series name of more than 64 characters, the length of `invoice_counters.series`, fails the
  boot check. MySQL's `INSERT IGNORE`, which makes the counter row, cut it to 64 and wrote it, so
  the issue found no counter under the full name.

## 0.1.2

Released on 2026-12-15. No migrations and no new errors; nothing to change when upgrading.

- `PendingInvoice::fixed_line(line, taxes)` and `CreditNote::fixed_line(..)`: a line whose taxes were worked out elsewhere, such as by Stripe Tax, kept as given whatever `INVOICES_TAX_ROUNDING` says, so the invoice comes to what was charged to the cent. Taxes that aren't one for each of the line's taxes, in its currency and on its side of zero, fail with `Error::InvalidLine`.
- `PendingInvoice::source(table, id)` and `CreditNote::source(..)`: the record it's made for, such as a shop's order or refund, which has one document on any number of servers; a second fails with `Error::AlreadyIssued`. `Invoice::of_source(table, id)` finds it.
- `Error::AlreadyIssued` for a record's second document names the first, such as `INV-2026-00001`, for two servers at once too, where it named the record. The `ticketing` feature uses the calls above.

Released on 2026-12-12. No migrations and no new errors; nothing to change when upgrading.

- Feature `ticketing`: a refund made again after laravel-ticketing's `RefundFailed` is credited once. The failed refund's credit note stands, as the buyer is owed it still, and a refund after it gives back only what goes beyond the credit notes before it; the same money again fails with `Error::AlreadyIssued`, naming the earlier credit note, which a listener of `RefundIssued` takes as done. Before, it was credited a second time. Tested against laravel-ticketing 0.2.1.

## 0.1.0

Released on 2026-12-11, for `laravel-rust` 0.3.0.

- Invoices and credit notes as models: drafts that change until issued, then never again, by the models' hooks; issued, paid and (where the law allows, with `INVOICES_ALLOW_VOID=true`) void, each one guarded transition. Seller from `INVOICES_SELLER_*`, a `Party` or a laravel-organization organization; buyer from a model that `HasInvoices`, or inline.
- Gap-free numbers across servers: a counter row per series, seller organization and period, taken by a conditional update inside the issuing transaction; patterns such as `INV-{year}-{number:5}`, yearly or never reset, more series from the provider. An invoice whose PDF can't be made takes no number.
- Lines with quantity, unit, unit price, discount and taxes, inclusive or added, in laravel-currency's `Money`; tax rounded once per rate on the invoice (EN 16931's way, the default) or per line, shared back by largest remainder, with no lost cent.
- Credit notes of everything left, of part of a line at its share, or of lines of their own, never more than the invoice or a line has left.
- HTML through MiniJinja and PDF/A-3 through Typst, both overridable, with the application's fonts from `resources/fonts`; the issued PDF kept on a disk and never rendered again; a signed download route (`INVOICES_DOWNLOAD_PATH`, or route `laravel_invoices::download` yourself), `Invoice::download()`, `InvoiceMail` and `invoices:pdf`.
- `InvoiceIssued`, `InvoicePaid`, `InvoiceVoided` and `InvoiceCredited`; `laravel_invoices::testing`; errors that say done already (`AlreadyIssued`, `AlreadyPaid`, `AlreadyVoided`) apart from not allowed, with a stable `code()` and a plain `message()` for JSON clients.
- Feature `ticketing`, on laravel-ticketing 0.2: its paid orders as invoices, line for line, and their refunds as credit notes, to the cent, one invoice per order and one credit note per refund on any number of servers.
- Tested on SQLite, PostgreSQL 16 and MySQL 8.4, with ten servers issuing in one series at once.
