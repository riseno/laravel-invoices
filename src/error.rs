use laravel::errors::Status;

/// Why an invoice, a line or a setting was refused. Each message says what to do next.
///
/// The package's async calls return a `laravel::Error` that carries it, which
/// [`Error::from_laravel`] gets back. Returned from a handler with `?`, a refusal of what was
/// asked (a change to an issued invoice, a credit of more than is left) answers `409` or `422`,
/// and a setting or a template that's wrong `500`.
///
/// ```
/// use laravel_invoices::{Error, Line};
/// use laravel_currency::Money;
///
/// let line = Line::new("Consulting", Money::of("100.00", "EUR")?).quantity("1,5");
///
/// assert!(matches!(line.check(), Err(Error::InvalidLine { .. })));
/// # Ok::<_, laravel_currency::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Status)]
#[non_exhaustive]
pub enum Error {
    /// An issued invoice or credit note was to be changed or deleted, or a line added to it.
    #[error(
        "{invoice} is issued, and an issued invoice never changes: correct it with invoice.credit(), or, with INVOICES_ALLOW_VOID=true, void it with invoice.void() while it's unpaid."
    )]
    #[status(409)]
    Issued { invoice: String },

    /// The invoice can't take this step from where it is, as `message` says.
    #[error("{invoice} can't be {action}: {message}")]
    #[status(409)]
    Transition {
        invoice: String,
        action: &'static str,
        message: String,
    },

    /// A draft can't be issued yet, as `message` says.
    #[error("{invoice} can't be issued yet: {message}")]
    #[status(422)]
    Incomplete { invoice: String, message: String },

    /// A line's quantity, percent or price isn't one an invoice can take.
    #[error("The line `{line}` {message}")]
    #[status(422)]
    InvalidLine { line: String, message: String },

    /// A credit note would give back more than is left of its invoice.
    #[error("{invoice} {message}")]
    #[status(422)]
    OverCredit { invoice: String, message: String },

    /// A setting isn't one the package can work with, as `message` says.
    #[error("{setting} {message}")]
    #[status(500)]
    Config { setting: String, message: String },

    /// The PDF couldn't be rendered from its template.
    #[error("The invoice PDF couldn't be rendered: {message}")]
    #[status(500)]
    Render { message: String },

    /// Money was refused by laravel-currency, as its message says.
    #[error(transparent)]
    #[status(422)]
    Money(#[from] laravel_currency::Error),
}

impl Error {
    /// The error of a setting that's wrong, as `message` says.
    pub(crate) fn config(setting: &str, message: impl Into<String>) -> Self {
        Self::Config {
            setting: setting.to_owned(),
            message: message.into(),
        }
    }

    /// The package's error inside a `laravel::Error`, as the async calls return it.
    ///
    /// ```
    /// use laravel_invoices::Error;
    ///
    /// let error: laravel::Error = Error::Issued { invoice: "INV-2026-00001".into() }.into();
    ///
    /// assert!(matches!(Error::from_laravel(&error), Some(Error::Issued { .. })));
    /// ```
    #[must_use]
    pub fn from_laravel(error: &laravel::Error) -> Option<&Self> {
        error.downcast_ref::<Self>()
    }
}
