//! laravel-ticketing's orders as invoices, and their refunds as credit notes (the `ticketing`
//! feature). An order's lines map one to one: each ticket or seat line, or each ticket line of a
//! bundle, becomes an invoice line with its discount and its taxes as checkout worked them out,
//! and each fee the buyer paid becomes a line with its taxes. Nothing is priced again, so the
//! invoice comes to exactly what the buyer was charged.

use laravel_currency::{Money, Rounding};
use laravel_ticketing::{LineKind, Order, OrderLine, OrderStatus, Refund, RefundStatus, Ticket};

use crate::models::Fixed;
use crate::models::totals::{self, ToPrice};
use crate::{Error, Invoice, InvoiceKind, Line, PendingInvoice, Tax, TaxRounding};

/// The table an invoice made from an order names as its source.
const ORDERS: &str = "ticketing_orders";
/// The table a credit note made from a refund names as its source.
const REFUNDS: &str = "ticketing_refunds";

/// An order's line as an invoice's, with what it came to, and what a refund shares out by.
struct Mapped {
    line: Line,
    fixed: Fixed,
    /// For a fee, whether a refund gives back its share.
    fee: Option<bool>,
    ticket_type_id: Option<i64>,
    seat_id: Option<i64>,
}

impl Invoice {
    /// A paid laravel-ticketing order as an invoice to issue: its lines one to one, with the
    /// amounts checkout charged, in the order's currency. Give it its buyer, then issue it:
    ///
    /// ```no_run
    /// use laravel_invoices::Invoice;
    ///
    /// # async fn example(order: laravel_ticketing::Order, user: impl laravel_invoices::HasInvoices) -> laravel::Result<()> {
    /// let invoice = Invoice::for_order(&order).await?.buyer(&user).issue().await?;
    /// assert_eq!(invoice.total, order.total);
    /// # Ok(()) }
    /// ```
    ///
    /// An order that wasn't paid is refused with [`Error::Incomplete`], and one invoiced
    /// already with [`Error::AlreadyIssued`], on any number of servers: an order has one
    /// invoice, so a listener of `OrderPaid` delivered twice takes that as done.
    pub async fn for_order(order: &Order) -> laravel::Result<PendingInvoice> {
        let name = format!("Order {}", order.id);
        if !matches!(
            order.status,
            OrderStatus::Paid | OrderStatus::Refunding | OrderStatus::Refunded
        ) {
            return Err(Error::Incomplete {
                invoice: name,
                message: format!("it's {}", order.status.as_str()),
                hint: "invoice an order once it's paid".to_owned(),
            }
            .into());
        }
        if let Some(invoice) = Self::of_order(order).await? {
            return Err(Error::AlreadyIssued {
                invoice: invoice.name(),
            }
            .into());
        }
        let mapped = map(order).await?;
        // Priced as the invoice will be: every tax is given, so the settings change nothing...
        let lines: Vec<ToPrice> = mapped
            .iter()
            .map(|mapped| ToPrice {
                description: mapped.line.description.clone(),
                amount: mapped.fixed.amount,
                taxes: mapped.line.taxes.clone(),
                given: Some(mapped.fixed.taxes.clone()),
            })
            .collect();
        let total = totals::price(
            &lines,
            order.total.currency,
            TaxRounding::Line,
            Rounding::HalfUp,
        )?
        .total;
        if total != order.total {
            return Err(Error::Incomplete {
                invoice: name,
                message: format!("its lines don't add up to its total of {}", order.total),
                hint: "invoice it from its lines with Invoice::make() instead".to_owned(),
            }
            .into());
        }
        let mut pending = Self::make()
            .currency(order.total.currency)
            .source(ORDERS, order.id);
        for mapped in mapped {
            pending = pending.fixed_line(mapped.line, mapped.fixed);
        }
        Ok(pending)
    }

    /// The invoice made for a laravel-ticketing order, if one was.
    ///
    /// ```no_run
    /// # async fn example(order: laravel_ticketing::Order) -> laravel::Result<()> {
    /// if let Some(invoice) = laravel_invoices::Invoice::of_order(&order).await? {
    ///     println!("{} is {}", order.id, invoice.name());
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn of_order(order: &Order) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(
                Self::source_type.eq(ORDERS)
                    & Self::source_id.eq(order.id)
                    & Self::kind.eq(InvoiceKind::Invoice),
            )
            .first()
            .await
    }

    /// A credit note for a laravel-ticketing refund of the order this invoice was made for, and
    /// the only one: a second for the same refund fails with [`Error::AlreadyIssued`], on any
    /// number of servers, so a listener of `RefundIssued` that runs twice credits it once. It
    /// gives back exactly the refund's `amount`, with its `tax`, shared over the invoice's
    /// lines as the refund's tickets, fees and taxes were: the refund's tax over the lines'
    /// taxes, its fees over the fees, and the rest over the tickets. A refund of tickets leaves
    /// out the fees that aren't refundable; money alone, such as `order.refund().amount(..)`,
    /// is of every line, or once every ticket went back before it, of the fees those kept.
    ///
    /// A refund the gateway couldn't pay, laravel-ticketing's `RefundFailed`, keeps its credit
    /// note, as the buyer is owed it still, so a refund made again after it gives back only what
    /// goes beyond that credit note: the same money again fails with [`Error::AlreadyIssued`],
    /// naming it, which the listener takes as done.
    ///
    /// ```no_run
    /// use laravel_ticketing::Order;
    ///
    /// # async fn example(refund: laravel_ticketing::Refund) -> laravel::Result<()> {
    /// let order = Order::find_or_fail(refund.order_id).await?;
    /// if let Some(invoice) = laravel_invoices::Invoice::of_order(&order).await? {
    ///     let credit_note = invoice.credit_refund(&refund).await?;
    ///     assert_eq!(credit_note.total, refund.amount);
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn credit_refund(&self, refund: &Refund) -> laravel::Result<Self> {
        if self.source_type.as_deref() != Some(ORDERS) || self.source_id != Some(refund.order_id) {
            return Err(self
                .refuse(
                    "credited",
                    &format!(
                        "it wasn't made for order {}, which the refund is of",
                        refund.order_id
                    ),
                    "credit the refund on Invoice::of_order(&order)",
                )
                .into());
        }
        let credited = Self::query()
            .filter(Self::source_type.eq(REFUNDS) & Self::source_id.eq(refund.id))
            .first()
            .await?;
        if let Some(credit_note) = credited {
            return Err(Error::AlreadyIssued {
                invoice: credit_note.name(),
            }
            .into());
        }
        // A credit note stands when its refund fails, as what the buyer is owed still, and the
        // money can go back again in a refund after it: each refund gives back first what the
        // credit notes before it gave back ahead of the money, so it's credited once...
        let earlier = Refund::query()
            .filter(Refund::order_id.eq(refund.order_id) & Refund::id.lt(refund.id))
            .order_by(Refund::id)
            .get()
            .await?;
        let notes = Self::query()
            .filter(
                Self::source_type.eq(REFUNDS)
                    & Self::source_id
                        .is_in(earlier.iter().map(|refund| refund.id).collect::<Vec<_>>()),
            )
            .get()
            .await?;
        let mut ahead = [0; 3];
        for earlier in &earlier {
            let note = notes.iter().find(|note| note.source_id == Some(earlier.id));
            // ponytail: a note's fees are taken as this gives them now, exact unless a refund
            // before it failed after it was made; keep each note's fees if that matters.
            let given = note.map_or([0; 3], |note| {
                [
                    note.total.amount,
                    note.tax.amount,
                    beyond(earlier, ahead)[2],
                ]
            });
            let paid = match earlier.status {
                RefundStatus::Failed => [0; 3],
                _ => [
                    earlier.amount.amount,
                    earlier.tax.amount,
                    earlier.fees.amount,
                ],
            };
            for at in 0..3 {
                ahead[at] = (ahead[at] + given[at] - paid[at]).max(0);
            }
            // ...its tax and fees only while some of its amount is.
            if ahead[0] == 0 {
                ahead = [0; 3];
            }
        }
        let [amount, tax, fees] = beyond(refund, ahead);
        if amount == 0 {
            let by = notes.iter().max_by_key(|note| note.source_id);
            return Err(Error::AlreadyIssued {
                invoice: by.map_or_else(|| self.name(), Self::name),
            }
            .into());
        }
        let mut part = refund.clone();
        (part.amount.amount, part.tax.amount, part.fees.amount) = (amount, tax, fees);

        let order = Order::find_or_fail(refund.order_id).await?;
        let mapped = map(&order).await?;
        let tickets = refund.tickets().get().await?;
        // Tickets go back with their share of every line but the fees kept from refunds of
        // tickets; money alone, from what's left of every line, which once every ticket went
        // back before it is those kept fees...
        let money = tickets.is_empty();
        let all_back = money && {
            let all = order.tickets().get().await?;
            !all.is_empty()
                && (all.iter()).all(|ticket| ticket.refund_id.is_some_and(|id| id < refund.id))
        };
        let of = |line: &Mapped| match line.fee {
            Some(false) => money,
            _ => !all_back,
        };
        let mut credit = self
            .credit()
            .notes(format!("Refund of order {}: {}", order.id, refund.reason))
            .source(REFUNDS, refund.id);
        let ids: Vec<i64> = (self.lines().get().await?)
            .iter()
            .map(|line| line.id)
            .collect();
        for (line, fixed) in shares(&mapped, &ids, of, &part, &tickets)? {
            credit = credit.fixed_line(line, fixed);
        }
        credit.await
    }
}

/// `order`'s lines as an invoice's, in order.
async fn map(order: &Order) -> laravel::Result<Vec<Mapped>> {
    let lines: Vec<OrderLine> = order.lines().get().await?;
    let zero = Money::zero(order.total.currency).map_err(Error::from)?;
    let under = |line: &OrderLine, kind: LineKind| -> Vec<&OrderLine> {
        lines
            .iter()
            .filter(|child| child.kind == kind && child.parent == Some(line.number))
            .collect()
    };
    let mut mapped = Vec::new();
    for line in &lines {
        let bundle = line.parent.and_then(|parent| {
            lines
                .iter()
                .find(|up| up.number == parent && up.kind == LineKind::Bundle)
        });
        let (description, fee) = match line.kind {
            LineKind::Ticket | LineKind::Seat if line.parent.is_none() => {
                (line.description.clone(), None)
            }
            LineKind::Ticket | LineKind::Seat if bundle.is_some() => (
                format!(
                    "{}: {}",
                    bundle.map_or("", |bundle| bundle.description.as_str()),
                    line.description
                ),
                None,
            ),
            LineKind::Fee if !line.absorbed => (line.description.clone(), Some(line.refundable)),
            _ => continue,
        };
        let discount = under(line, LineKind::Discount)
            .iter()
            .try_fold(zero, |sum, discount| sum.add(discount.amount.negate()))
            .map_err(Error::from)?;
        let taxes = under(line, LineKind::Tax);
        let mut invoice_line = Line::new(description, line.unit_price).quantity(line.quantity);
        for tax in &taxes {
            let mut rate = Tax::new(tax.description.clone(), tax.percent.to_string());
            rate.inclusive = tax.inclusive;
            invoice_line = invoice_line.tax(rate);
        }
        if !discount.is_zero() {
            invoice_line = invoice_line.discount(discount);
        }
        mapped.push(Mapped {
            line: invoice_line,
            fixed: Fixed {
                amount: line.amount.subtract(discount).map_err(Error::from)?,
                discount,
                taxes: taxes.iter().map(|tax| tax.amount).collect(),
                credits_line_id: None,
            },
            fee,
            ticket_type_id: line.ticket_type_id,
            seat_id: line.seat_id,
        });
    }
    Ok(mapped)
}

/// The credit note's lines for `refund`, of the lines it's `of`: its tax shared over their
/// taxes, its fees over their fees, and what's left over their tickets, each by largest
/// remainder, so they come to the refund exactly. A part none of whose lines it's of, as
/// ticketing's totals of what's left can give after money alone, is shared over every line of
/// its kind. Tickets given back count against their line of the invoice, `ids` in its order, as
/// a credit of some of the line would, so a credit of the line after it gives back only the rest.
fn shares(
    mapped: &[Mapped],
    ids: &[i64],
    of: impl Fn(&Mapped) -> bool,
    refund: &Refund,
    tickets: &[Ticket],
) -> Result<Vec<(Line, Fixed)>, Error> {
    let over = |kind: fn(&Mapped) -> bool| -> Vec<usize> {
        let all: Vec<usize> = (0..mapped.len()).filter(|&at| kind(&mapped[at])).collect();
        let picked: Vec<usize> = (all.iter().copied())
            .filter(|&at| of(&mapped[at]))
            .collect();
        if picked.is_empty() { all } else { picked }
    };
    let weight = |money: &Money| money.amount.unsigned_abs();
    let taxes: Vec<(usize, usize)> = over(|line| !line.fixed.taxes.is_empty())
        .into_iter()
        .flat_map(|at| (0..mapped[at].fixed.taxes.len()).map(move |index| (at, index)))
        .collect();
    let tax_shares = share(
        refund.tax,
        &taxes
            .iter()
            .map(|&(at, index)| weight(&mapped[at].fixed.taxes[index]))
            .collect::<Vec<_>>(),
    )?;
    let fees = over(|line| line.fee.is_some());
    let fee_shares = share(
        refund.fees,
        &fees
            .iter()
            .map(|&at| weight(&mapped[at].fixed.amount))
            .collect::<Vec<_>>(),
    )?;
    let mut added = Money::zero(refund.amount.currency)?;
    for (&(at, index), amount) in taxes.iter().zip(&tax_shares) {
        if !mapped[at].line.taxes[index].inclusive {
            added = added.add(*amount)?;
        }
    }
    let rest = refund.amount.subtract(refund.fees)?.subtract(added)?;
    let sold = over(|line| line.fee.is_none());
    let sold_shares = share(
        rest,
        &sold
            .iter()
            .map(|&at| weight(&mapped[at].fixed.amount))
            .collect::<Vec<_>>(),
    )?;

    let mut amounts = vec![Money::zero(refund.amount.currency)?; mapped.len()];
    for (&at, amount) in fees
        .iter()
        .zip(fee_shares)
        .chain(sold.iter().zip(sold_shares))
    {
        amounts[at] = amount;
    }
    let mut lines = Vec::new();
    for (at, line) in mapped.iter().enumerate() {
        let line_taxes: Vec<Money> = taxes
            .iter()
            .zip(&tax_shares)
            .filter(|((on, _), _)| *on == at)
            .map(|(_, amount)| *amount)
            .collect();
        if amounts[at].is_zero() && line_taxes.iter().all(|tax| tax.is_zero()) {
            continue;
        }
        let count = tickets
            .iter()
            .filter(|ticket| {
                Some(ticket.ticket_type_id) == line.ticket_type_id || line.ticket_type_id.is_none()
            })
            .filter(|ticket| line.seat_id.is_none() || ticket.seat_id == line.seat_id)
            .count();
        // Tickets by how many went back; fees and money alone as one of their share...
        let back = (count > 0 && line.fee.is_none()).then_some(count);
        let credit = Line {
            discount: None,
            ..line.line.clone()
        };
        let credit = match back {
            Some(count) => credit.quantity(count),
            None => Line {
                unit_price: amounts[at],
                ..credit
            }
            .quantity(1),
        };
        lines.push((
            credit,
            Fixed {
                amount: amounts[at],
                discount: Money::zero(refund.amount.currency)?,
                taxes: line_taxes,
                credits_line_id: back.and(ids.get(at).copied()),
            },
        ));
    }
    Ok(lines)
}

/// What of `refund`'s amount, tax and fees, in minor units, goes beyond what credit notes gave
/// back `ahead` of the money: all of it when nothing is.
fn beyond(refund: &Refund, ahead: [i64; 3]) -> [i64; 3] {
    let amount = (refund.amount.amount - ahead[0]).max(0);
    let rest = |part: Money, ahead: i64| (part.amount - ahead).min(amount).max(0);
    [
        amount,
        rest(refund.tax, ahead[1]),
        rest(refund.fees, ahead[2]),
    ]
}

/// `total` shared by `weights`, the leftovers to the largest remainders; evenly when every
/// weight is zero, and nothing when there's nothing to share it over and nothing to share.
fn share(total: Money, weights: &[u64]) -> Result<Vec<Money>, Error> {
    if weights.is_empty() {
        return if total.is_zero() {
            Ok(Vec::new())
        } else {
            Err(Error::OverCredit {
                invoice: "The refund".into(),
                message: format!("gives back {total} that the order's invoice has no line for"),
            })
        };
    }
    let even;
    let weights = if weights.iter().all(|weight| *weight == 0) {
        even = vec![1; weights.len()];
        &even
    } else {
        weights
    };
    Ok(total.allocate(weights)?)
}
