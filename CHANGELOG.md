# Changelog

## Unreleased

- Invoices and credit notes as models: drafts that change until issued, then never again, by the models' hooks; issued, paid and void, each one guarded transition; seller from `INVOICES_SELLER_*`, a `Party` or a laravel-organization organization; buyer from a model that `HasInvoices`, or inline.
- Gap-free numbers across servers: a counter row per series, seller organization and period, taken by a conditional update inside the issuing transaction; patterns such as `INV-{year}-{number:5}`, yearly or never reset, more series from the provider.
- Lines with quantity, unit, unit price, discount and taxes, inclusive or added, in laravel-currency's `Money`; tax rounded once per rate on the invoice (EN 16931's way, the default) or per line, shared back by largest remainder, with no lost cent.
- Credit notes of everything left, of part of a line at its share, or of lines of their own, never more than the invoice or a line has left.
- HTML through MiniJinja and PDF/A-3 through Typst, both overridable; the issued PDF kept on a disk; a signed download route, `Invoice::download()`, `InvoiceMail` and `invoices:pdf`.
- `InvoiceIssued`, `InvoicePaid`, `InvoiceVoided` and `InvoiceCredited`; `laravel_invoices::testing`.
- Feature `ticketing`: laravel-ticketing's paid orders as invoices, line for line, and their refunds as credit notes, to the cent.
