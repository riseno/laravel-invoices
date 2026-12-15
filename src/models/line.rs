use laravel::db::Json;
use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::numeric::Decimal;
use laravel::time::Timestamp;
use laravel_currency::{Money, Rounding};
use serde::{Deserialize, Serialize};

use crate::{Error, Invoice};

/// A number a quantity or a percent is: an integer, decimal text such as `"1.5"`, or a
/// `Decimal`. Never a float, which can't hold 0.1 exactly.
///
/// ```
/// use laravel_invoices::Number;
///
/// assert_eq!(3.into_text(), "3");
/// assert_eq!("1.50".into_text(), "1.50");
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't a number an invoice takes: pass an integer or decimal text such as \"1.5\"",
    label = "a float can't hold most decimals exactly"
)]
pub trait Number {
    /// The number as decimal text, checked when the line is.
    fn into_text(self) -> String;
}

macro_rules! numbers {
    ($($kind:ty),*) => {$(
        impl Number for $kind {
            fn into_text(self) -> String {
                self.to_string()
            }
        }
    )*};
}

numbers!(
    i8, i16, i32, i64, u8, u16, u32, u64, usize, &str, String, &String, Decimal, &Decimal
);

/// A tax on a line, such as VAT 20%: added to its price, or with [`inclusive`](Self::inclusive)
/// in it. Several taxes on one line, such as a state's and a city's, are each a percentage of
/// the same price, as laravel-ticketing's tax rates are.
///
/// ```
/// use laravel_invoices::Tax;
///
/// let vat = Tax::new("VAT", "20");
/// let sales_tax = Tax::new("Sales tax", "8.875");
/// let in_the_price = Tax::new("VAT", "20").inclusive();
/// let zero_rated = Tax::new("VAT zero-rated", 0);
/// # assert!(in_the_price.inclusive && !vat.inclusive && sales_tax.percent == "8.875" && zero_rated.percent == "0");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tax {
    /// What the invoice calls it, such as `VAT`.
    pub name: String,
    /// The rate in percent, as decimal text: `"20"`, `"8.875"`, `"0"`.
    pub percent: String,
    /// Whether the line's price includes it, rather than having it added.
    #[serde(default)]
    pub inclusive: bool,
}

impl Tax {
    /// A tax of `percent` named `name`, added to the line's price.
    ///
    /// ```
    /// let vat = laravel_invoices::Tax::new("VAT", "20");
    /// # assert_eq!(vat.name, "VAT");
    /// ```
    pub fn new(name: impl Into<String>, percent: impl Number) -> Self {
        Self {
            name: name.into(),
            percent: percent.into_text(),
            inclusive: false,
        }
    }

    /// The line's price includes this tax, as prices for consumers in Europe do: 120.00 with VAT
    /// 20% included is 100.00 and 20.00 of VAT.
    ///
    /// ```
    /// let vat = laravel_invoices::Tax::new("VAT", "20").inclusive();
    /// # assert!(vat.inclusive);
    /// ```
    #[must_use]
    pub fn inclusive(mut self) -> Self {
        self.inclusive = true;
        self
    }

    /// `VAT 20%`, as invoices show it.
    ///
    /// ```
    /// assert_eq!(laravel_invoices::Tax::new("VAT", "20").label(), "VAT 20%");
    /// ```
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} {}%", self.name, self.percent)
    }

    /// The percent as a number from 0 to 100, or why it isn't one.
    pub(crate) fn rate(&self) -> Result<Decimal, String> {
        if self.name.trim().is_empty() {
            return Err(
                "has a tax without a name: name it as invoices should show it, such as VAT".into(),
            );
        }
        percent(&self.percent).ok_or_else(|| {
            format!(
                "has {} at {}%: a tax is a percent from 0 to 100, such as \"20\"",
                self.name, self.percent
            )
        })
    }
}

/// `text` as a percent from 0 to 100, or `None`.
pub(crate) fn percent(text: &str) -> Option<Decimal> {
    let percent: Decimal = text.trim().parse().ok()?;
    (Decimal::from(0) <= percent && percent <= Decimal::from(100)).then(|| percent.normalized())
}

/// A line to add to an invoice: a description, a quantity (1 unless it says), a unit price, a
/// discount, a unit and taxes. [`Invoice::make`] and [`Invoice::add_line`] take it, and keep it
/// as an [`InvoiceLine`].
///
/// ```
/// use laravel_currency::Money;
/// use laravel_invoices::{Line, Tax};
///
/// let line = Line::new("Consulting", Money::of("150.00", "EUR")?)
///     .quantity("7.5")
///     .unit("hour")
///     .discount_percent("10")
///     .tax(Tax::new("VAT", "20"));
/// # assert_eq!(line.quantity, "7.5");
/// # Ok::<_, laravel_currency::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// What's sold.
    pub description: String,
    /// How many, as decimal text.
    pub quantity: String,
    /// What's counted, such as `hour` or `kg`.
    pub unit: Option<String>,
    /// What one costs: net, or with its taxes when they're inclusive.
    pub unit_price: Money,
    /// An amount off the line.
    pub discount: Option<Money>,
    /// A percent off the line, worked out when it's added.
    pub discount_percent: Option<String>,
    /// Its taxes, each a percent of the same price.
    pub taxes: Vec<Tax>,
}

impl Line {
    /// One of `description` at `unit_price`.
    ///
    /// ```
    /// use laravel_currency::Money;
    ///
    /// let line = laravel_invoices::Line::new("Hosting", Money::of("20.00", "EUR")?);
    /// # assert_eq!(line.quantity, "1");
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    pub fn new(description: impl Into<String>, unit_price: Money) -> Self {
        Self {
            description: description.into(),
            quantity: "1".to_owned(),
            unit: None,
            unit_price,
            discount: None,
            discount_percent: None,
            taxes: Vec::new(),
        }
    }

    /// How many: an integer or decimal text, such as `3` or `"1.5"`.
    ///
    /// ```
    /// # use laravel_currency::Money;
    /// let line = laravel_invoices::Line::new("Hosting", Money::of("20.00", "EUR")?).quantity(12);
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn quantity(mut self, quantity: impl Number) -> Self {
        self.quantity = quantity.into_text();
        self
    }

    /// What's counted, such as `hour`, `day` or `kg`.
    ///
    /// ```
    /// # use laravel_currency::Money;
    /// let line = laravel_invoices::Line::new("Consulting", Money::of("150.00", "EUR")?).unit("hour");
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    /// An amount off the line, before tax, in the line's currency.
    ///
    /// ```
    /// # use laravel_currency::Money;
    /// let line = laravel_invoices::Line::new("Hosting", Money::of("20.00", "EUR")?)
    ///     .discount(Money::of("5.00", "EUR")?);
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn discount(mut self, amount: Money) -> Self {
        self.discount = Some(amount);
        self.discount_percent = None;
        self
    }

    /// A percent off the line, before tax, such as `"10"`.
    ///
    /// ```
    /// # use laravel_currency::Money;
    /// let line = laravel_invoices::Line::new("Hosting", Money::of("20.00", "EUR")?).discount_percent(10);
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn discount_percent(mut self, percent: impl Number) -> Self {
        self.discount_percent = Some(percent.into_text());
        self.discount = None;
        self
    }

    /// A tax on the line. Call it again for another, such as a city's beside a state's.
    ///
    /// ```
    /// # use laravel_currency::Money;
    /// use laravel_invoices::{Line, Tax};
    ///
    /// let line = Line::new("Hosting", Money::of("20.00", "USD")?)
    ///     .tax(Tax::new("State tax", "6.25"))
    ///     .tax(Tax::new("City tax", "2.5"));
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn tax(mut self, tax: Tax) -> Self {
        self.taxes.push(tax);
        self
    }

    /// Whether an invoice can take the line: a quantity that's a number, a price from zero up, a
    /// discount from nothing to what the line comes to, and taxes from 0 to 100 percent, in the
    /// line's currency. A line that takes off, such as a deposit paid, has a negative quantity,
    /// and no discount.
    ///
    /// ```
    /// use laravel_currency::Money;
    /// use laravel_invoices::{Line, Tax};
    ///
    /// let line = Line::new("Hosting", Money::of("20.00", "EUR")?);
    /// assert!(line.clone().check().is_ok());
    /// assert!(line.clone().tax(Tax::new("VAT", "120")).check().is_err());
    /// assert!(line.discount(Money::of("25.00", "EUR")?).check().is_err());
    /// # Ok::<_, laravel_currency::Error>(())
    /// ```
    pub fn check(&self) -> Result<(), Error> {
        let quantity = self.quantity_number()?.normalized();
        if self.unit_price.is_negative() {
            return Err(self.invalid(format!(
                "has a price of {}: a price is never below zero, so give a line that takes off a negative quantity instead, such as -1",
                self.unit_price
            )));
        }
        let discount = self.discount_amount(Rounding::HalfUp)?;
        // A discount of nothing is none, as a line read back from an invoice has...
        let past = self.discount.is_some_and(|discount| !discount.is_zero())
            && (self.unit_price.exact().multiply(quantity))
                .subtract(discount)
                .round(Rounding::Floor)?
                .is_negative();
        if discount.is_negative() || past {
            return Err(self.invalid(format!(
                "has a discount of {discount}: a discount takes off from nothing to what the line comes to, and a line below zero takes none"
            )));
        }
        for tax in &self.taxes {
            tax.rate().map_err(|message| self.invalid(message))?;
        }
        Ok(())
    }

    /// The quantity as a number.
    pub(crate) fn quantity_number(&self) -> Result<Decimal, Error> {
        self.quantity.trim().parse::<Decimal>().map_err(|_| {
            self.invalid(format!(
                "has a quantity of `{}`: give a number such as 3 or \"1.5\", with a point and no thousands separator",
                self.quantity
            ))
        })
    }

    /// What the line comes to before tax is added: the quantity at the unit price, rounded by
    /// `rounding`, less the discount.
    pub(crate) fn amount(&self, rounding: Rounding) -> Result<Money, Error> {
        let gross = self
            .unit_price
            .multiply(self.quantity_number()?.normalized(), rounding)?;
        Ok(gross.subtract(self.discount_amount(rounding)?)?)
    }

    /// The discount as money: the amount given, or the percent of the quantity at the unit price.
    pub(crate) fn discount_amount(&self, rounding: Rounding) -> Result<Money, Error> {
        let zero = Money::zero(self.unit_price.currency)?;
        match (&self.discount, &self.discount_percent) {
            (Some(discount), _) => {
                if discount.currency != self.unit_price.currency {
                    return Err(self.invalid(format!(
                        "has a discount in {} and a price in {}: give both in one currency",
                        discount.currency, self.unit_price.currency
                    )));
                }
                Ok(*discount)
            }
            (None, Some(text)) => {
                let off = percent(text).ok_or_else(|| {
                    self.invalid(format!(
                        "has a discount of {text}%: a discount is a percent from 0 to 100, such as \"10\""
                    ))
                })?;
                let gross = self
                    .unit_price
                    .exact()
                    .multiply(self.quantity_number()?.normalized());
                Ok(gross.multiply(off).divide(100).round(rounding)?)
            }
            (None, None) => Ok(zero),
        }
    }

    pub(crate) fn invalid(&self, message: impl Into<String>) -> Error {
        Error::InvalidLine {
            line: self.description.clone(),
            message: message.into(),
        }
    }
}

/// One tax on a stored line, with what it came to.
///
/// ```no_run
/// # fn example(line: laravel_invoices::InvoiceLine) {
/// for tax in line.taxes.iter() {
///     println!("{} {}%: {}", tax.name, tax.percent, tax.amount);
/// }
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LineTax {
    /// The tax's name, such as `VAT`.
    pub name: String,
    /// Its rate in percent, as decimal text.
    pub percent: String,
    /// Whether the line's price includes it.
    pub inclusive: bool,
    /// What it comes to on the line.
    pub amount: Money,
}

impl LineTax {
    /// The tax this is of, without its amount.
    pub(crate) fn tax(&self) -> Tax {
        Tax {
            name: self.name.clone(),
            percent: self.percent.clone(),
            inclusive: self.inclusive,
        }
    }
}

/// A line of an invoice or a credit note, as it was added, with what it comes to. Lines are in
/// the order they were added (by `id`), and are numbered from 1 in that order on the invoice.
///
/// `amount` is the quantity at the unit price less the discount: net, or with the line's taxes
/// when they're inclusive. `net`, `tax`, `total` and the amounts of `taxes` are worked out again
/// for the whole invoice when it's issued, and never change after: with
/// `INVOICES_TAX_ROUNDING=total`, each rate's tax is rounded once on the invoice and shared back
/// over its lines, so the lines add up to the invoice's totals exactly.
///
/// A line of an issued invoice can't be created, changed or deleted, and no line moves to
/// another invoice or changes the amounts it was given (`fixed`, `credits_line_id`) through the
/// model.
///
/// ```no_run
/// # async fn example(invoice: laravel_invoices::Invoice) -> laravel::Result<()> {
/// for (number, line) in invoice.lines().get().await?.iter().enumerate() {
///     println!("{}. {} × {} at {}: {}", number + 1, line.quantity, line.description, line.unit_price, line.net);
/// }
/// # Ok(()) }
/// ```
#[model(table = "invoice_lines", hooks)]
#[non_exhaustive]
pub struct InvoiceLine {
    pub id: i64,
    pub invoice_id: i64,
    pub description: String,
    /// How many, as decimal text.
    pub quantity: String,
    pub unit: Option<String>,
    #[embed]
    pub unit_price: Money,
    /// The amount off the line, zero for none.
    #[embed]
    pub discount: Money,
    /// The percent the discount was worked out from, if it was one.
    pub discount_percent: Option<String>,
    /// The quantity at the unit price, less the discount.
    #[embed]
    pub amount: Money,
    /// What the line comes to without its taxes.
    #[embed]
    pub net: Money,
    /// Its taxes added up.
    #[embed]
    pub tax: Money,
    /// `net` and `tax`.
    #[embed]
    pub total: Money,
    /// Each of its taxes, with what it comes to on the line.
    pub taxes: Json<Vec<LineTax>>,
    /// Whether its amounts were given rather than worked out here: a line given with
    /// `fixed_line`, a credit note's share of an invoice's line, or a line of a laravel-ticketing
    /// order. Pricing keeps them as they are.
    #[default]
    pub fixed: bool,
    /// For a line of a credit note, the line of the invoice it gives back some of.
    pub credits_line_id: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub invoice: BelongsTo<Invoice>,
}

impl InvoiceLine {
    /// The line as a [`Line`], to add it to another invoice.
    ///
    /// ```no_run
    /// # async fn example(line: laravel_invoices::InvoiceLine, draft: laravel_invoices::Invoice) -> laravel::Result<()> {
    /// draft.add_line(line.to_line()).await?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_line(&self) -> Line {
        Line {
            description: self.description.clone(),
            quantity: self.quantity.clone(),
            unit: self.unit.clone(),
            unit_price: self.unit_price,
            discount: self.discount_percent.is_none().then_some(self.discount),
            discount_percent: self.discount_percent.clone(),
            taxes: self.taxes.iter().map(LineTax::tax).collect(),
        }
    }
}

/// Refuse a write to a line whose invoice isn't a draft, as its row is now.
async fn draft_only(invoice_id: i64) -> laravel::Result<()> {
    let invoice = Invoice::locked(invoice_id).await?;
    if !invoice.is_draft() {
        return Err(invoice.issued().into());
    }
    Ok(())
}

impl Hooks for InvoiceLine {
    async fn creating(line: &mut Draft<Self>) -> laravel::Result<()> {
        draft_only(line.get(Self::invoice_id).copied().unwrap_or_default()).await
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        draft_only(*changes.old(Self::invoice_id)).await?;
        // A line stays on its invoice, and the amounts the package gave it stay as given...
        if changes.has(Self::invoice_id)
            || changes.has(Self::fixed)
            || changes.has(Self::credits_line_id)
            || *changes.old(Self::fixed)
        {
            return Err(self
                .to_line()
                .invalid(
                    "keeps its invoice and the amounts it was given: delete it, and add another with invoice.add_line(..)",
                )
                .into());
        }
        Ok(())
    }

    async fn deleting(&self) -> laravel::Result<()> {
        draft_only(self.invoice_id).await
    }
}
