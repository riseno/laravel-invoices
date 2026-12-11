use laravel::db::{self, Value};
use laravel::model::Model;
use serde::{Deserialize, Serialize};

use crate::{Error, Invoice};

/// A seller's or buyer's details, as an invoice shows them and keeps them: copied onto the
/// invoice when it's made, so a customer who moves later doesn't change their old invoices.
///
/// `country` is the ISO 3166 code (`FR`), and `tax_id` the VAT or sales tax number, which most
/// countries require on an invoice between businesses.
///
/// ```
/// use laravel_invoices::Party;
///
/// let buyer = Party::new("Acme SARL")
///     .address("12 rue de la Paix")
///     .city("Paris")
///     .postcode("75002")
///     .country("FR")
///     .tax_id("FR12345678901")
///     .email("billing@acme.example");
/// # assert_eq!(buyer.address, ["12 rue de la Paix"]);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
#[serde(default)]
pub struct Party {
    /// The name invoices are made out to or from.
    pub name: String,
    /// The street lines, in order.
    pub address: Vec<String>,
    pub city: Option<String>,
    pub postcode: Option<String>,
    /// The state, province or county.
    pub region: Option<String>,
    /// The ISO 3166 alpha-2 code, such as `FR`.
    pub country: Option<String>,
    /// The VAT or sales tax number.
    pub tax_id: Option<String>,
    pub email: Option<String>,
}

impl Party {
    /// A party called `name`.
    ///
    /// ```
    /// let seller = laravel_invoices::Party::new("Studio Nord GmbH");
    /// # assert_eq!(seller.name, "Studio Nord GmbH");
    /// ```
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// A street line. Call it again for the next.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").address("Building 4").address("1 Main Street");
    /// # assert_eq!(party.address.len(), 2);
    /// ```
    #[must_use]
    pub fn address(mut self, line: impl Into<String>) -> Self {
        self.address.push(line.into());
        self
    }

    /// The city.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").city("Paris");
    /// ```
    #[must_use]
    pub fn city(mut self, city: impl Into<String>) -> Self {
        self.city = Some(city.into());
        self
    }

    /// The postcode.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").postcode("75002");
    /// ```
    #[must_use]
    pub fn postcode(mut self, postcode: impl Into<String>) -> Self {
        self.postcode = Some(postcode.into());
        self
    }

    /// The state, province or county.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme Inc.").region("CA");
    /// ```
    #[must_use]
    pub fn region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// The country's ISO 3166 alpha-2 code, such as `FR`, kept in capitals.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").country("fr");
    /// # assert_eq!(party.country.as_deref(), Some("FR"));
    /// ```
    #[must_use]
    pub fn country(mut self, code: impl Into<String>) -> Self {
        self.country = Some(code.into().trim().to_uppercase());
        self
    }

    /// The VAT or sales tax number.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").tax_id("FR12345678901");
    /// ```
    #[must_use]
    pub fn tax_id(mut self, tax_id: impl Into<String>) -> Self {
        self.tax_id = Some(tax_id.into());
        self
    }

    /// The address invoices are sent to.
    ///
    /// ```
    /// let party = laravel_invoices::Party::new("Acme").email("billing@acme.example");
    /// ```
    #[must_use]
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    /// The postcode and city on one line, as most countries write them: `75002 Paris`.
    pub(crate) fn locality(&self) -> Option<String> {
        let parts: Vec<&str> = [&self.postcode, &self.city, &self.region]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|part| !part.trim().is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// The key of a model invoices are made out to: the `u64` that `laravel new` generates, or an
/// `i64`. The invoice keeps it as an `i64`.
///
/// ```
/// use laravel_invoices::BuyerKey;
///
/// assert_eq!(42_u64.to_i64(), 42);
/// ```
pub trait BuyerKey: Copy + Send + Sync + 'static + private::Sealed {
    /// The key as the invoice keeps it.
    fn to_i64(self) -> i64;
}

impl BuyerKey for i64 {
    fn to_i64(self) -> i64 {
        self
    }
}

// A bijection, so a key past `i64::MAX`, which no database's sequence reaches, still names one
// model...
impl BuyerKey for u64 {
    fn to_i64(self) -> i64 {
        self.cast_signed()
    }
}

mod private {
    pub trait Sealed {}
    impl Sealed for i64 {}
    impl Sealed for u64 {}
}

/// A model invoices are made out to, such as the application's user or a team, as Cashier's
/// `Billable` is. Implement it with an empty `impl` for a model with `name` and `email`
/// columns, or say where its details are:
///
/// ```no_run
/// use laravel::model::model;
/// use laravel_invoices::{HasInvoices, Party};
///
/// #[model]
/// pub struct User {
///     pub id: u64,
///     pub name: String,
///     pub email: String,
///     pub vat_number: Option<String>,
/// }
///
/// impl HasInvoices for User {
///     fn billing_details(&self) -> Party {
///         let party = Party::new(&self.name).email(&self.email);
///         match &self.vat_number {
///             Some(vat) => party.tax_id(vat),
///             None => party,
///         }
///     }
/// }
/// ```
///
/// `Invoice::make().buyer(&user)` copies the details onto the invoice and remembers the model,
/// so `user.invoices()` finds it, and `user.invoices().find_or_fail(id)` finds one of theirs, or
/// fails with a `404` for anyone else's, as Cashier's `findInvoiceOrFail` does.
pub trait HasInvoices: Model<Key: BuyerKey> {
    /// The details an invoice shows for the model: its `name` and `email` columns. Override it
    /// to add an address and a tax ID.
    ///
    /// ```no_run
    /// # fn example(user: impl laravel_invoices::HasInvoices) {
    /// let details = user.billing_details();
    /// # }
    /// ```
    fn billing_details(&self) -> Party {
        let text = |name: &str| {
            let field = Self::META.columns.iter().find(|field| field.name == name)?;
            match (field.value)(self) {
                Value::Text(Some(text)) => Some(text.into_owned()),
                _ => None,
            }
        };
        Party {
            name: text("name").unwrap_or_default(),
            email: text("email"),
            ..Party::default()
        }
    }

    /// The invoices and credit notes made out to the model, drafts too, oldest first: a query,
    /// as a relation's is. `.find_or_fail(id)` on it is one of theirs, or a `404`.
    ///
    /// ```no_run
    /// use laravel_invoices::{Invoice, InvoiceStatus};
    ///
    /// # async fn example(user: impl laravel_invoices::HasInvoices, id: i64) -> laravel::Result<()> {
    /// let unpaid = user.invoices().filter(Invoice::status.eq(InvoiceStatus::Issued)).get().await?;
    /// let theirs = user.invoices().find_or_fail(id).await?;
    /// # Ok(()) }
    /// ```
    fn invoices(&self) -> db::Builder<Invoice> {
        Invoice::query()
            .filter(
                Invoice::buyer_type.eq(Self::META.table)
                    & Invoice::buyer_id.eq(Self::META.key.get(self).to_i64()),
            )
            .order_by(Invoice::id)
    }
}

/// What [`PendingInvoice::buyer`](crate::PendingInvoice::buyer) takes: a model that
/// [`HasInvoices`], or a [`Party`] given inline.
///
/// ```no_run
/// use laravel_invoices::{Invoice, Party};
///
/// # fn example(user: impl laravel_invoices::HasInvoices) {
/// let to_the_user = Invoice::make().buyer(&user);
/// let to_anyone = Invoice::make().buyer(Party::new("Walk-in customer"));
/// # }
/// ```
pub trait IntoBuyer {
    /// The details, and the model's table and key, if it's a model.
    fn into_buyer(self) -> (Party, Option<(&'static str, i64)>);
}

impl IntoBuyer for Party {
    fn into_buyer(self) -> (Party, Option<(&'static str, i64)>) {
        (self, None)
    }
}

impl<M: HasInvoices> IntoBuyer for &M {
    fn into_buyer(self) -> (Party, Option<(&'static str, i64)>) {
        (
            self.billing_details(),
            Some((M::META.table, M::META.key.get(self).to_i64())),
        )
    }
}

/// What [`PendingInvoice::seller`](crate::PendingInvoice::seller) takes: a [`Party`], or with
/// the `organization` feature a laravel-organization `Organization`, whose invoices are then
/// numbered apart from other organizations'.
///
/// ```no_run
/// use laravel_invoices::{Invoice, Party};
///
/// let invoice = Invoice::make().seller(Party::new("Studio Nord GmbH").country("DE"));
/// ```
pub trait IntoSeller {
    /// The details, and the organization whose numbering the invoice takes, if any, or why they
    /// can't be a seller's.
    fn into_seller(self) -> Result<(Party, Option<i64>), Error>;
}

impl IntoSeller for Party {
    fn into_seller(self) -> Result<(Party, Option<i64>), Error> {
        Ok((self, None))
    }
}

/// An organization sells under its name and the details in its settings' `invoices` object, as
/// [`Party`] names them: `address`, a street line or a list of them, and `city`, `postcode`,
/// `region`, `country` (its ISO 3166 code), `tax_id` and `email`, each text. It numbers its
/// invoices apart from other organizations'. Any other key or shape is refused with
/// [`Error::Config`] naming it, such as `settings.invoices.postcode`, when the invoice is saved
/// or issued, so no detail is left off without a word.
///
/// ```no_run
/// # async fn example(mut acme: laravel_organization::Organization) -> laravel::Result<()> {
/// use laravel_invoices::Invoice;
/// use laravel_organization::HasSettings;
///
/// acme.settings_mut().set("invoices", serde_json::json!({
///     "address": "Torstraße 9",
///     "postcode": "10115",
///     "city": "Berlin",
///     "country": "DE",
///     "tax_id": "DE987654321",
/// })).await?;
/// let invoice = Invoice::make().seller(&acme);
/// # Ok(()) }
/// ```
#[cfg(feature = "organization")]
impl IntoSeller for &laravel_organization::Organization {
    fn into_seller(self) -> Result<(Party, Option<i64>), Error> {
        let mut party = match self.settings.get("invoices") {
            Some(details) => organization_details(details, &self.name)?,
            None => Party::default(),
        };
        if party.name.trim().is_empty() {
            party.name.clone_from(&self.name);
        }
        Ok((party, Some(self.id)))
    }
}

/// The organization `name`'s `settings.invoices` as a seller's details, or the error that names
/// the key that isn't one.
#[cfg(feature = "organization")]
fn organization_details(details: &serde_json::Value, name: &str) -> Result<Party, Error> {
    use serde_json::Value;

    let refuse = |key: &str, message: String| {
        Error::config(
            &format!("settings.invoices{key}"),
            format!("of the organization `{name}` {message}"),
        )
    };
    let Value::Object(fields) = details else {
        return Err(refuse(
            "",
            format!(
                "is {details}: give an object such as {{\"address\": \"Torstraße 9\", \"city\": \"Berlin\"}}"
            ),
        ));
    };
    let mut party = Party::default();
    for (key, value) in fields {
        let at = format!(".{key}");
        let text = || match value {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.clone())),
            other => Err(refuse(&at, format!("is {other}: give it as text"))),
        };
        match key.as_str() {
            "name" => party.name = text()?.unwrap_or_default(),
            "address" => {
                let lines = match value {
                    Value::Null => Some(Vec::new()),
                    Value::String(line) => Some(vec![line.clone()]),
                    Value::Array(lines) => (lines.iter())
                        .map(|line| line.as_str().map(str::to_owned))
                        .collect(),
                    _ => None,
                };
                party.address = lines.ok_or_else(|| {
                    refuse(
                        &at,
                        format!("is {value}: give a street line, or a list of them, as text"),
                    )
                })?;
            }
            "city" => party.city = text()?,
            "postcode" => party.postcode = text()?,
            "region" => party.region = text()?,
            "country" => {
                party.country = (text()?)
                    .map(|country| {
                        crate::config::country_code(&country).ok_or_else(|| {
                            refuse(&at, format!("is `{country}`: {}", crate::config::COUNTRY))
                        })
                    })
                    .transpose()?;
            }
            "tax_id" => party.tax_id = text()?,
            "email" => party.email = text()?,
            _ => {
                return Err(refuse(
                    &at,
                    "isn't a detail an invoice shows: give address, city, postcode, region, country, tax_id or email".to_owned(),
                ));
            }
        }
    }
    Ok(party)
}
