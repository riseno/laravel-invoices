use laravel::db::Transaction;
use laravel_currency::MoneyBlueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("invoices", |table| {
            table.id();
            table.string("kind").length(16).default("invoice");
            table.string("status").length(16).default("draft");
            table.string("series").length(64);
            table.string("number").length(64).nullable();
            table.big_integer("sequence").nullable();
            table.big_integer("counter_id").nullable();
            table.big_integer("organization_id").nullable();
            table.foreign_id("credited_invoice_id").nullable().references("invoices");
            table.json("seller");
            table.json("buyer");
            table.string("buyer_type").nullable();
            table.big_integer("buyer_id").nullable();
            table.string("source_type").nullable();
            table.big_integer("source_id").nullable();
            table.date("issue_date").nullable();
            table.date("supply_date").nullable();
            table.date("due_date").nullable();
            table.big_integer("due_days").nullable();
            table.text("notes").nullable();
            table.text("payment_terms").nullable();
            table.money("subtotal");
            table.money("tax");
            table.money("total");
            table.money("credited");
            table.json("taxes");
            table.timestamp("issued_at").nullable();
            table.timestamp("paid_at").nullable();
            table.timestamp("voided_at").nullable();
            table.string("pdf_disk").nullable();
            table.string("pdf_path").nullable();
            table.timestamps();
            // No number twice from one counter, whatever happens to the counter's row, and one
            // document of a record, such as an order's invoice, on any number of servers...
            table.unique(["counter_id", "sequence"]);
            table.unique(["source_type", "source_id"]);
            table.index(["buyer_type", "buyer_id"]);
            table.index(["organization_id", "status"]);
        })
        .await?;
    tx.schema()
        .create("invoice_lines", |table| {
            table.id();
            table.foreign_id("invoice_id").constrained().cascade_on_delete();
            table.text("description");
            table.string("quantity").length(48);
            table.string("unit").length(32).nullable();
            table.money("unit_price");
            table.money("discount");
            table.string("discount_percent").length(16).nullable();
            table.money("amount");
            table.money("net");
            table.money("tax");
            table.money("total");
            table.json("taxes");
            table.boolean("fixed").default(false);
            table.big_integer("credits_line_id").nullable().index();
            table.timestamps();
        })
        .await?;
    // One row per series, seller organization (0 for none) and period (the year, or empty for a
    // series that never starts again): issuing takes its next number by updating it.
    tx.schema()
        .create("invoice_counters", |table| {
            table.id();
            table.string("series").length(64);
            table.big_integer("organization_id").default(0);
            table.string("period").length(8);
            table.big_integer("number");
            table.date("last_issued_on");
            table.timestamps();
            table.unique(["series", "organization_id", "period"]);
        })
        .await
}
