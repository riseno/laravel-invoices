use std::str::FromStr;

use laravel::config::filesystems::Filesystems;
use laravel::config::{Env, Section};
use laravel_currency::Rounding;

use crate::{Error, Party, Reset, TaxRounding};

/// The package's settings, read from the environment. Change them in `with_config` with
/// `config.section_mut::<InvoicesConfig>()`.
///
/// | Variable | Default | What it sets |
/// | --- | --- | --- |
/// | `INVOICES_SELLER_NAME` | | The seller's name, on every invoice that doesn't name another |
/// | `INVOICES_SELLER_ADDRESS` | | Its street lines, separated by `\|` |
/// | `INVOICES_SELLER_CITY`, `INVOICES_SELLER_POSTCODE`, `INVOICES_SELLER_REGION` | | Its city, postcode, and state or province |
/// | `INVOICES_SELLER_COUNTRY` | | Its country's ISO 3166 code, such as `FR` |
/// | `INVOICES_SELLER_TAX_ID` | | Its VAT or sales tax number |
/// | `INVOICES_SELLER_EMAIL` | | Its billing address |
/// | `INVOICES_NUMBER` | `INV-{year}-{number:5}` | How invoices are numbered |
/// | `INVOICES_CREDIT_NOTE_NUMBER` | `CN-{year}-{number:5}` | How credit notes are numbered |
/// | `INVOICES_RESET` | `yearly` | When both start again from 1: `yearly` or `never` ([`Reset`]) |
/// | `INVOICES_TAX_ROUNDING` | `total` | `total`: each rate's tax rounded once on the invoice, as EN 16931 does; `line`: each line's rounded and added up ([`TaxRounding`]) |
/// | `INVOICES_ROUNDING` | `half_up` | The rounding mode, as laravel-currency's `Rounding` names it: `half_up`, `half_even`, `down`... |
/// | `INVOICES_DUE_DAYS` | `30` | Days from issue to the due date, when an invoice doesn't say |
/// | `INVOICES_ALLOW_VOID` | `false` | Whether `invoice.void()` may cancel an unpaid invoice; off, a credit note corrects it |
/// | `INVOICES_TIMEZONE` | `UTC` | The timezone an invoice's issue date is in |
/// | `INVOICES_LOCALE` | `en` | The locale money is shown in on invoices |
/// | `INVOICES_DISK` | the default disk | The storage disk issued PDFs are kept on |
/// | `INVOICES_PATH` | `invoices` | The directory on it |
/// | `INVOICES_DOWNLOAD_PATH` | `/invoices/{invoice}/download` | The signed download route's path, with `{invoice}` in it |
/// | `INVOICES_DOWNLOAD_ROUTE` | `true` | Whether the package registers that route; `false` to route `laravel_invoices::download` yourself |
///
/// A setting that isn't one of these values stops the application starting, with an error that
/// names it: a disk that isn't defined, a path that leaves the disk, a locale or a country code
/// that isn't one, among the rest.
///
/// ```no_run
/// use laravel::Application;
/// use laravel_invoices::{InvoicesConfig, TaxRounding};
///
/// let app = Application::configure().with_config(|config, _| {
///     let invoices = config.section_mut::<InvoicesConfig>();
///     invoices.number = "{year}/{number:4}".to_owned();
///     invoices.tax_rounding = TaxRounding::Line;
///     invoices.allow_void = true;
/// });
/// # let _ = app;
/// ```
#[derive(Clone, Debug, Section)]
#[non_exhaustive]
pub struct InvoicesConfig {
    /// The seller's name.
    #[env("INVOICES_SELLER_NAME")]
    pub seller_name: Option<String>,
    /// The seller's street lines.
    #[env("INVOICES_SELLER_ADDRESS", separator = "|")]
    pub seller_address: Vec<String>,
    /// The seller's city.
    #[env("INVOICES_SELLER_CITY")]
    pub seller_city: Option<String>,
    /// The seller's postcode.
    #[env("INVOICES_SELLER_POSTCODE")]
    pub seller_postcode: Option<String>,
    /// The seller's state, province or county.
    #[env("INVOICES_SELLER_REGION")]
    pub seller_region: Option<String>,
    /// The seller's country, as an ISO 3166 code.
    #[env("INVOICES_SELLER_COUNTRY")]
    pub seller_country: Option<String>,
    /// The seller's VAT or sales tax number.
    #[env("INVOICES_SELLER_TAX_ID")]
    pub seller_tax_id: Option<String>,
    /// The seller's billing address.
    #[env("INVOICES_SELLER_EMAIL")]
    pub seller_email: Option<String>,
    /// How invoices are numbered.
    #[env("INVOICES_NUMBER", default = "INV-{year}-{number:5}")]
    pub number: String,
    /// How credit notes are numbered.
    #[env("INVOICES_CREDIT_NOTE_NUMBER", default = "CN-{year}-{number:5}")]
    pub credit_note_number: String,
    /// When numbering starts again from 1.
    #[env("INVOICES_RESET", default = Reset::Yearly)]
    pub reset: Reset,
    /// Where taxes are rounded.
    #[env("INVOICES_TAX_ROUNDING", default = TaxRounding::Total)]
    pub tax_rounding: TaxRounding,
    /// The rounding mode, as laravel-currency's `Rounding` names it in snake case in
    /// `INVOICES_ROUNDING`.
    #[env(with = rounding, default = Rounding::HalfUp)]
    pub rounding: Rounding,
    /// Days from issue to the due date.
    #[env("INVOICES_DUE_DAYS", default = 30)]
    pub due_days: i64,
    /// Whether `invoice.void()` may cancel an issued invoice. Off by default: where the law
    /// corrects an issued invoice only with a credit note, as in France and Germany, leave it off.
    #[env("INVOICES_ALLOW_VOID", default = false)]
    pub allow_void: bool,
    /// The timezone of issue dates.
    #[env("INVOICES_TIMEZONE", default = "UTC")]
    pub timezone: String,
    /// The locale money is shown in.
    #[env("INVOICES_LOCALE", default = "en")]
    pub locale: String,
    /// The disk issued PDFs are kept on; the default disk when unset.
    #[env("INVOICES_DISK")]
    pub disk: Option<String>,
    /// The directory on the disk.
    #[env("INVOICES_PATH", default = "invoices")]
    pub path: String,
    /// The signed download route's path, which names the invoice as `{invoice}`.
    #[env("INVOICES_DOWNLOAD_PATH", default = "/invoices/{invoice}/download")]
    pub download_path: String,
    /// Whether the package registers the download route, with the `pdf` feature.
    #[env("INVOICES_DOWNLOAD_ROUTE", default = true)]
    pub download_route: bool,
}

impl InvoicesConfig {
    /// The settings of the running application.
    pub(crate) fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    /// The seller the settings describe.
    pub(crate) fn seller(&self) -> Party {
        Party {
            name: self.seller_name.clone().unwrap_or_default(),
            address: self.seller_address.clone(),
            city: self.seller_city.clone(),
            postcode: self.seller_postcode.clone(),
            region: self.seller_region.clone(),
            country: self
                .seller_country
                .as_deref()
                .map(|country| country.trim().to_uppercase()),
            tax_id: self.seller_tax_id.clone(),
            email: self.seller_email.clone(),
        }
    }

    /// `INVOICES_TIMEZONE` as a timezone.
    pub(crate) fn timezone(&self) -> Result<laravel::time::tz::TimeZone, Error> {
        laravel::time::tz::TimeZone::get(&self.timezone).map_err(|_| {
            Error::config(
                "INVOICES_TIMEZONE",
                format!(
                    "is `{}`: give an IANA timezone such as Europe/Paris",
                    self.timezone
                ),
            )
        })
    }

    /// Every setting the package reads, checked, for the boot check, with the disks the
    /// application has. A disk's own settings are checked when it's first used, as resolving one
    /// here would stop tests faking it.
    pub(crate) fn check(&self, filesystems: &Filesystems) -> Result<(), Error> {
        self.timezone()?;
        if !(0..=3650).contains(&self.due_days) {
            return Err(Error::config(
                "INVOICES_DUE_DAYS",
                format!("is {}: give a number of days from 0 to 3650", self.due_days),
            ));
        }
        if self.download_route && !self.download_path.contains("{invoice}") {
            return Err(Error::config(
                "INVOICES_DOWNLOAD_PATH",
                format!(
                    "is `{}`: give a path with {{invoice}} in it, such as /billing/{{invoice}}/pdf, or set INVOICES_DOWNLOAD_ROUTE=false and route laravel_invoices::download yourself",
                    self.download_path
                ),
            ));
        }
        let disk = self.disk.as_deref().unwrap_or(&filesystems.default);
        if !filesystems.disks.contains_key(disk) {
            return Err(Error::config(
                "INVOICES_DISK",
                format!(
                    "is `{disk}`, which isn't a disk: give one of {}, or add it in with_config with config.filesystems.add_disk(..)",
                    filesystems
                        .disks
                        .keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        // What a storage path may hold, as the disks check it when a PDF is written...
        let leaves = self.path.split('/').any(|part| {
            part == ".." || part.starts_with(".laravel-storage-") || part.contains('\\')
        }) || self.path.chars().any(char::is_control);
        if leaves {
            return Err(Error::config(
                "INVOICES_PATH",
                format!(
                    "is `{}`: give a directory inside the disk, such as invoices, without `..` or backslashes",
                    self.path
                ),
            ));
        }
        if self
            .locale
            .replace('_', "-")
            .parse::<icu_locale::Locale>()
            .is_err()
        {
            return Err(Error::config(
                "INVOICES_LOCALE",
                format!(
                    "is `{}`, which isn't a locale: give a language tag such as en, en-US or de-DE",
                    self.locale
                ),
            ));
        }
        if let Some(country) = &self.seller_country
            && country_code(country).is_none()
        {
            return Err(Error::config(
                "INVOICES_SELLER_COUNTRY",
                format!("is `{country}`: {COUNTRY}"),
            ));
        }
        Ok(())
    }
}

/// `country` as an ISO 3166 alpha-2 code such as `FR`, in capitals, if it's one.
pub(crate) fn country_code(country: &str) -> Option<String> {
    let code = country.trim().to_uppercase();
    (code.len() == 2 && code.chars().all(|char| char.is_ascii_uppercase())).then_some(code)
}

/// What to give for a country that isn't one.
pub(crate) const COUNTRY: &str = "give the country's ISO 3166 code, such as DE or FR";

/// `text`, a serde name such as `half_up`, as a `T`.
pub(crate) fn named<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(text.trim().to_lowercase())).ok()
}

/// `INVOICES_ROUNDING`, as `Rounding` has no `FromStr` of its own.
fn rounding(env: &Env) -> Option<Rounding> {
    env.get::<Mode>("INVOICES_ROUNDING").map(|mode| mode.0)
}

struct Mode(Rounding);

impl FromStr for Mode {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        named(text)
            .map(Self)
            .ok_or("give a rounding mode such as `half_up`, `half_even`, `up` or `down`")
    }
}
