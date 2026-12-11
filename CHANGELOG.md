# Changelog

## Unreleased

- Invoices and credit notes as models: drafts that change until issued, then never again, by the models' hooks; issued, paid and void, each one guarded transition; seller from `INVOICES_SELLER_*`, a `Party` or a laravel-organization organization; buyer from a model that `HasInvoices`, or inline.
- Gap-free numbers across servers: a counter row per series, seller organization and period, taken by a conditional update inside the issuing transaction; patterns such as `INV-{year}-{number:5}`, yearly or never reset, more series from the provider.
- Lines with quantity, unit, unit price, discount and taxes, inclusive or added, in laravel-currency's `Money`; tax rounded once per rate on the invoice (EN 16931's way, the default) or per line, shared back by largest remainder, with no lost cent.
- Credit notes of everything left, of part of a line at its share, or of lines of their own, never more than the invoice or a line has left.
- HTML through MiniJinja and PDF/A-3 through Typst, both overridable; the issued PDF kept on a disk; a signed download route, `Invoice::download()`, `InvoiceMail` and `invoices:pdf`.
- `InvoiceIssued`, `InvoicePaid`, `InvoiceVoided` and `InvoiceCredited`; `laravel_invoices::testing`.
- Feature `ticketing`, on laravel-ticketing 0.2 from crates.io: its paid orders as invoices, line for line, with each tax's percent as checkout kept it, and their refunds as credit notes, to the cent; money given back once every ticket went back is credited from the fees those refunds kept, and a part of a refund the lines it's of can't take, as ticketing's totals of what's left can give after money alone, is shared over every line of its kind.
- `void()` is off by default: with `INVOICES_ALLOW_VOID` unset it fails with `Error::Transition`, which says to issue a credit note instead, as some countries, France and Germany for example, require; `INVOICES_ALLOW_VOID=true` (`allow_void`) turns it on.
- The download route's path is `INVOICES_DOWNLOAD_PATH` (`download_path`, by default `/invoices/{invoice}/download`), checked at boot for `{invoice}`, and `INVOICES_DOWNLOAD_ROUTE=false` registers none, for an application to route `laravel_invoices::download` itself.
