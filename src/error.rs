use laravel::errors::Status;
use serde::Serialize;
use serde_json::{Value, json};

/// Why an invoice, a line or a setting was refused. Its `Display` is for the developer, and says
/// what to do next in code; [`message`](Self::message) is for the people the application serves,
/// in plain words, and [`code`](Self::code) names it for a client.
///
/// The package's async calls return a `laravel::Error` that carries it. Returned from a handler
/// with `?`, a refusal of what was asked (a change to an issued invoice, a credit of more than is
/// left) answers `409` or `422`, and a setting or a template that's wrong `500`. A request that
/// expects JSON gets `{"message": .., "error": .., ..}`: the plain message, the code, and the
/// refusal's fields, such as `invoice`, and the developer's message is logged at `debug`.
/// [`InvoicesError`] checks which it is, and [`Error::from_laravel`] gets it back to match on its
/// fields:
///
/// ```no_run
/// use laravel_invoices::prelude::*;
///
/// # async fn example(draft: Invoice) -> laravel::Result<()> {
/// match draft.issue().await {
///     Ok(invoice) => { /* send it */ }
///     Err(error) if error.is_already_issued() => { /* another server issued it: nothing to do */ }
///     Err(error) => return Err(error),
/// }
/// # Ok(()) }
/// ```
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
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Status, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Error {
    /// An issued invoice or credit note was to be changed or deleted, or a line added to it.
    #[error(
        "{invoice} is issued, and an issued invoice never changes: correct it with invoice.credit(), or, with INVOICES_ALLOW_VOID=true, void it with invoice.void() while it's unpaid."
    )]
    #[status(409)]
    Issued { invoice: String },

    /// It's issued already: a draft issued twice, or the one document of a laravel-ticketing
    /// order or refund made again. Nothing changed, so a listener delivered twice takes it as
    /// done.
    #[error(
        "{invoice} is issued already, so nothing changed: a listener delivered twice can take it as done, with error.is_already_issued()"
    )]
    #[status(409)]
    AlreadyIssued { invoice: String },

    /// It's paid already. Nothing changed.
    #[error(
        "{invoice} is paid already, so nothing changed: a webhook delivered twice can take it as done, with error.is_already_paid()"
    )]
    #[status(409)]
    AlreadyPaid { invoice: String },

    /// It's void already. Nothing changed.
    #[error("{invoice} is void already, so nothing changed")]
    #[status(409)]
    AlreadyVoided { invoice: String },

    /// The invoice can't take this step from where it is, as `message` says: a refusal, unlike
    /// the `Already` errors.
    #[error("{invoice} can't be {action}: {message}{}", then(hint))]
    #[status(409)]
    NotAllowed {
        invoice: String,
        action: &'static str,
        message: String,
        #[serde(skip)]
        hint: String,
    },

    /// A draft can't be issued yet, as `message` says.
    #[error("{invoice} can't be issued yet: {message}{}", then(hint))]
    #[status(422)]
    Incomplete {
        invoice: String,
        message: String,
        #[serde(skip)]
        hint: String,
    },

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
    #[serde(skip)]
    Money(#[from] laravel_currency::Error),
}

/// `: hint`, or nothing for none.
fn then(hint: &str) -> String {
    if hint.is_empty() {
        String::new()
    } else {
        format!(": {hint}")
    }
}

impl Error {
    /// The error of a setting that's wrong, as `message` says.
    pub(crate) fn config(setting: &str, message: impl Into<String>) -> Self {
        Self::Config {
            setting: setting.to_owned(),
            message: message.into(),
        }
    }

    /// What to tell the people the application serves, such as staff through a JSON API, in
    /// plain words: no code, unlike the developer's `Display`. It's the `message` a JSON client
    /// gets.
    ///
    /// ```
    /// use laravel_invoices::Error;
    ///
    /// let issued = Error::Issued { invoice: "INV-2026-00001".into() };
    /// assert_eq!(issued.message(), "INV-2026-00001 is issued, so it can't be changed: correct it with a credit note.");
    /// assert!(issued.to_string().contains("invoice.credit()"));
    /// ```
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Issued { invoice } => format!(
                "{invoice} is issued, so it can't be changed: correct it with a credit note."
            ),
            Self::AlreadyIssued { invoice } => format!("{invoice} is issued already."),
            Self::AlreadyPaid { invoice } => format!("{invoice} is paid already."),
            Self::AlreadyVoided { invoice } => format!("{invoice} is void already."),
            Self::NotAllowed {
                invoice,
                action,
                message,
                ..
            } => format!("{invoice} can't be {action}: {message}."),
            Self::Incomplete {
                invoice, message, ..
            } => format!("{invoice} can't be issued yet: {message}."),
            Self::InvalidLine { line, message } => format!("The line `{line}` {message}."),
            Self::OverCredit { invoice, message } => format!("{invoice} {message}."),
            Self::Config { .. } => "Invoices aren't set up right yet.".to_owned(),
            Self::Render { .. } => "The invoice's PDF couldn't be made.".to_owned(),
            Self::Money(error) => error.to_string(),
        }
    }

    /// The body a JSON client gets: the plain [`message`](Self::message), the
    /// [`code`](Self::code) as `error`, and the refusal's fields but a `message` of its own,
    /// which the plain message says.
    pub(crate) fn body(&self) -> Value {
        let mut body = json!({ "message": self.message(), "error": self.code() });
        if let Ok(Value::Object(tagged)) = serde_json::to_value(self)
            && let Some((_, Value::Object(fields))) = tagged.into_iter().next()
        {
            for (field, value) in fields {
                if field != "message" {
                    body[field] = value;
                }
            }
        }
        body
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

/// The checks of [`InvoicesError`], one per variant, each with its doc comment and example.
macro_rules! checks {
    ($($method:ident => $variant:ident,)*) => {
        /// Checks on a `laravel::Error` for each refusal, so the common case needs no `match`:
        /// `error.is_already_issued()`. It's in the prelude. [`Error::from_laravel`] gets the
        /// refusal back, to match on its fields.
        ///
        /// ```no_run
        /// use laravel_invoices::prelude::*;
        ///
        /// # async fn example(invoice: Invoice) -> laravel::Result<()> {
        /// match invoice.mark_paid().await {
        ///     Err(error) if error.is_already_paid() => { /* the webhook came twice */ }
        ///     result => { result?; }
        /// }
        /// # Ok(()) }
        /// ```
        pub trait InvoicesError {
            $(
                #[doc = concat!("Whether this is [`Error::", stringify!($variant), "`].")]
                ///
                /// ```
                /// use laravel_invoices::prelude::*;
                ///
                #[doc = concat!("fn refused(error: &laravel::Error) -> bool {\n    error.", stringify!($method), "()\n}")]
                /// ```
                fn $method(&self) -> bool;
            )*
        }

        impl Error {
            /// The refusal's name for a client, as JSON's `error` gives it: its variant in snake
            /// case, as its check has it, such as `already_issued` for
            /// [`is_already_issued`](InvoicesError::is_already_issued).
            ///
            /// ```
            /// use laravel_invoices::Error;
            ///
            /// assert_eq!(Error::AlreadyPaid { invoice: "INV-2026-00001".into() }.code(), "already_paid");
            /// ```
            #[must_use]
            pub fn code(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => &stringify!($method)[3..],)*
                }
            }
        }

        impl InvoicesError for laravel::Error {
            $(
                fn $method(&self) -> bool {
                    matches!(self.downcast_ref(), Some(Error::$variant { .. }))
                }
            )*
        }
    };
}

checks! {
    is_issued => Issued,
    is_already_issued => AlreadyIssued,
    is_already_paid => AlreadyPaid,
    is_already_voided => AlreadyVoided,
    is_not_allowed => NotAllowed,
    is_incomplete => Incomplete,
    is_invalid_line => InvalidLine,
    is_over_credit => OverCredit,
    is_config => Config,
    is_render => Render,
    is_money => Money,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_json_clients_a_code_a_plain_message_and_the_fields() {
        let refused = Error::NotAllowed {
            invoice: "INV-2026-00001".into(),
            action: "voided",
            message: "it's paid".into(),
            hint: "give the money back with invoice.credit() instead".into(),
        };
        let body = refused.body();
        assert_eq!(body["error"], "not_allowed");
        assert_eq!(
            body["message"],
            "INV-2026-00001 can't be voided: it's paid."
        );
        assert_eq!(
            (&body["invoice"], &body["action"]),
            (&json!("INV-2026-00001"), &json!("voided"))
        );
        assert_eq!(body.get("hint"), None, "no code reaches a client");
        assert!(refused.to_string().ends_with("invoice.credit() instead"));

        let money = Error::Money(laravel_currency::Error::Overflow).body();
        assert_eq!(money["error"], "money");
        assert!(money["message"].as_str().unwrap().contains("too large"));
        assert_eq!(
            Error::AlreadyIssued {
                invoice: "INV-2026-00001".into()
            }
            .body(),
            json!({
                "message": "INV-2026-00001 is issued already.",
                "error": "already_issued",
                "invoice": "INV-2026-00001",
            })
        );
    }
}
