// The invoice's PDF. It reads the invoice's Document from invoice.json: every amount and date
// is already written out. Override it at resources/views/vendor/invoices/invoice.typ.
#let invoice = json("invoice.json")
#let muted = rgb("#57606a")
#let rule = rgb("#d0d7de")

#set document(title: invoice.title + " " + invoice.number, author: invoice.seller.name)
#set page(paper: "a4", margin: (x: 2cm, y: 2cm))
#set text(size: 9.5pt, fill: rgb("#1f2328"))

#let label(body) = text(fill: muted, size: 8pt, upper(body))
#let party(heading, who) = [
  #label(heading) \
  *#who.name* \
  #for line in who.address [#line \ ]
  #if who.tax_id != none [Tax ID #who.tax_id \ ]
  #if who.email != none [#who.email]
]

#grid(
  columns: (1fr, auto),
  [
    #text(size: 20pt, weight: "bold", invoice.title) \
    #text(fill: muted, invoice.number)
    #if invoice.credits != none [\ #text(fill: muted, "Corrects invoice " + invoice.credits)]
    #if invoice.draft [\ #text(fill: rgb("#9a6700"), weight: "bold", "DRAFT")]
  ],
  align(right)[
    #if invoice.issue_date != none [#text(fill: muted, "Issued") #invoice.issue_date \ ]
    #if invoice.supply_date != none [#text(fill: muted, "Supplied") #invoice.supply_date \ ]
    #if invoice.due_date != none [#text(fill: muted, "Due") #invoice.due_date]
  ],
)

#v(1.2em)
#grid(columns: (1fr, 1fr), gutter: 2em, party("From", invoice.seller), party("To", invoice.buyer))
#v(1.2em)

#table(
  columns: (auto, 1fr, auto, auto, auto, auto, auto),
  stroke: (x, y) => if y == 0 { (bottom: rule) } else { (bottom: rgb("#eaeef2")) },
  align: (x, y) => if x in (2, 3, 4, 6) { right } else { left },
  inset: (x: 4pt, y: 6pt),
  table.header(..("#", "Description", "Quantity", "Unit price", "Discount", "Tax", "Amount").map(label)),
  ..invoice.lines.map(line => (
    str(line.number),
    line.description,
    line.quantity + if line.unit != none { " " + line.unit } else { "" },
    line.unit_price,
    if line.discount != none { line.discount } else { "" },
    line.taxes.join(", "),
    line.amount,
  )).flatten(),
)

#align(right, box(width: 50%, table(
  columns: (1fr, auto),
  stroke: none,
  align: (left, right),
  inset: (x: 4pt, y: 4pt),
  [Subtotal], invoice.subtotal,
  ..invoice.taxes.map(tax => ([#tax.label #text(fill: muted, "on " + tax.base)], tax.amount)).flatten(),
  table.hline(stroke: 0.8pt),
  text(weight: "bold", size: 11pt, "Total " + invoice.currency), text(weight: "bold", size: 11pt, invoice.total),
)))

#if invoice.payment_terms != none [
  #v(1.5em)
  #label("Payment") \
  #invoice.payment_terms
]
#if invoice.notes != none [
  #v(1em)
  #label("Notes") \
  #invoice.notes
]
