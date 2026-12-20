//! Gap-free numbers. Each series has a counter row per seller organization and period in
//! `invoice_counters`, and issuing takes the next number with one conditional update of that
//! row, inside the issuing transaction. The row stays locked until the transaction ends, so
//! servers issuing in one series take turns, and a rollback gives the number back.

use std::collections::BTreeMap;

use laravel::db::{self, col, values};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{Error, InvoiceKind, InvoicesConfig};

pub(crate) const COUNTERS: &str = "invoice_counters";

/// When a series starts again from 1.
///
/// ```
/// use laravel_invoices::{Reset, Series};
///
/// let till = Series::new("POS-{number:6}").reset(Reset::Never);
/// # assert_eq!(till.reset, Reset::Never);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reset {
    /// On the first issue of each calendar year, in `INVOICES_TIMEZONE`.
    #[default]
    Yearly,
    /// Never: one count for good.
    Never,
}

impl std::str::FromStr for Reset {
    type Err = &'static str;

    /// `yearly` or `never`, as `INVOICES_RESET` gives it.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        crate::config::named(text).ok_or("give `yearly` or `never`")
    }
}

/// How a series of documents is numbered: a pattern and when it starts again.
///
/// A pattern has `{number}`, the count in its series, or `{number:5}` padded with zeros to five
/// digits, and may have `{year}` (four digits) and `{month}` (two), of the issue date. A series
/// that starts again each year needs `{year}`, so its numbers stay unique.
///
/// ```
/// use laravel::time::civil::date;
/// use laravel_invoices::Series;
///
/// let series = Series::new("INV-{year}-{number:5}");
/// assert_eq!(series.format(date(2026, 12, 11), 42), "INV-2026-00042");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Series {
    /// The pattern, such as `INV-{year}-{number:5}`.
    pub pattern: String,
    /// When it starts again from 1.
    pub reset: Reset,
}

impl Series {
    /// A series numbered by `pattern`, starting again each year.
    ///
    /// ```
    /// let series = laravel_invoices::Series::new("{year}/{number:4}");
    /// ```
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            reset: Reset::Yearly,
        }
    }

    /// Start again as `reset` says.
    ///
    /// ```
    /// use laravel_invoices::{Reset, Series};
    ///
    /// let series = Series::new("POS-{number:6}").reset(Reset::Never);
    /// ```
    #[must_use]
    pub fn reset(mut self, reset: Reset) -> Self {
        self.reset = reset;
        self
    }

    /// The number of the `number`th document of the period `date` is in.
    ///
    /// ```
    /// use laravel::time::civil::date;
    /// use laravel_invoices::Series;
    ///
    /// assert_eq!(Series::new("{year}{month}-{number}").format(date(2027, 1, 4), 7), "202701-7");
    /// ```
    #[must_use]
    pub fn format(&self, date: Date, number: i64) -> String {
        // A pattern with a `{` left open is refused at boot, so it's never a series'...
        let Some(pieces) = pieces(&self.pattern) else {
            return self.pattern.clone();
        };
        pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(text) => text.to_owned(),
                Piece::Part("year") => format!("{:04}", date.year()),
                Piece::Part("month") => format!("{:02}", date.month()),
                Piece::Part("number") => number.to_string(),
                Piece::Part(part) => match part
                    .strip_prefix("number:")
                    .and_then(|width| width.parse().ok())
                {
                    Some(width) => format!("{number:0width$}"),
                    None => format!("{{{part}}}"),
                },
            })
            .collect()
    }

    /// The period a number on `date` counts in: its year, or one for good.
    pub(crate) fn period(&self, date: Date) -> String {
        match self.reset {
            Reset::Yearly => format!("{:04}", date.year()),
            Reset::Never => String::new(),
        }
    }

    /// The pattern with what tells numbers apart only in looks taken out: `{number:5}` as
    /// `{number}`, and the text as a file name keeps it.
    fn alike(&self) -> String {
        pieces(&self.pattern)
            .unwrap_or_default()
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(text) => crate::render::safe(text),
                Piece::Part(part) if part.starts_with("number") => "{number}".to_owned(),
                Piece::Part(part) => format!("{{{part}}}"),
            })
            .collect()
    }

    /// Whether the pattern numbers every document uniquely, or why not, for `setting`.
    pub(crate) fn check(&self, setting: &str) -> Result<(), Error> {
        let tokens: Vec<&str> = pieces(&self.pattern)
            .ok_or_else(|| {
                Error::config(
                    setting,
                    format!("is `{}`: a `{{` isn't closed", self.pattern),
                )
            })?
            .into_iter()
            .filter_map(|piece| match piece {
                Piece::Part(part) => Some(part),
                Piece::Text(_) => None,
            })
            .collect();
        for token in &tokens {
            let known = matches!(*token, "year" | "month" | "number")
                || token.strip_prefix("number:").is_some_and(|width| {
                    width
                        .parse::<u8>()
                        .is_ok_and(|width| (1..=12).contains(&width))
                });
            if !known {
                return Err(Error::config(
                    setting,
                    format!(
                        "is `{}`: `{{{token}}}` isn't a part a number can have; use {{year}}, {{month}}, {{number}} or {{number:5}}",
                        self.pattern
                    ),
                ));
            }
        }
        if !tokens.iter().any(|token| token.starts_with("number")) {
            return Err(Error::config(
                setting,
                format!(
                    "is `{}`: add {{number}}, such as INV-{{year}}-{{number:5}}",
                    self.pattern
                ),
            ));
        }
        if self.reset == Reset::Yearly && !tokens.contains(&"year") {
            return Err(Error::config(
                setting,
                format!(
                    "is `{}` and starts again every year, so its numbers would repeat: add {{year}}, or set INVOICES_RESET=never",
                    self.pattern
                ),
            ));
        }
        Ok(())
    }
}

/// A piece of a pattern: text as it is, or a `{part}`.
enum Piece<'a> {
    Text(&'a str),
    Part(&'a str),
}

/// `pattern` in pieces, or `None` when a `{` isn't closed.
fn pieces(pattern: &str) -> Option<Vec<Piece<'_>>> {
    let mut pieces = Vec::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        let end = start + rest[start..].find('}')?;
        pieces.push(Piece::Text(&rest[..start]));
        pieces.push(Piece::Part(&rest[start + 1..end]));
        rest = &rest[end + 1..];
    }
    pieces.push(Piece::Text(rest));
    Some(pieces)
}

/// The series the application numbers documents in: `invoice` and `credit_note` from the
/// settings, and any the service provider was given.
#[derive(Clone, Debug)]
pub(crate) struct Numbering {
    pub series: BTreeMap<String, Series>,
}

impl Numbering {
    /// The built-in series from `config`, and `custom` over them.
    pub(crate) fn new(config: &InvoicesConfig, custom: &BTreeMap<String, Series>) -> Self {
        let mut series = BTreeMap::from([
            (
                InvoiceKind::Invoice.series().to_owned(),
                Series::new(&config.number).reset(config.reset),
            ),
            (
                InvoiceKind::CreditNote.series().to_owned(),
                Series::new(&config.credit_note_number).reset(config.reset),
            ),
        ]);
        series.extend(
            custom
                .iter()
                .map(|(name, series)| (name.clone(), series.clone())),
        );
        Self { series }
    }

    /// Every series checked, for the boot check.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let setting = |name: &str| match name {
            "invoice" => "INVOICES_NUMBER".to_owned(),
            "credit_note" => "INVOICES_CREDIT_NOTE_NUMBER".to_owned(),
            other => format!("The series `{other}`"),
        };
        // Numbers, and the PDFs' file names, that only padding or punctuation tell apart would
        // name two documents of one seller alike...
        let mut seen: Vec<(&str, &Series)> = Vec::new();
        for (name, series) in &self.series {
            // `invoice_counters.series` is a `varchar(64)`, and the counter row is made with
            // `insert_or_ignore`, which MySQL's `INSERT IGNORE` would write cut, for the issue to
            // find no row under the full name.
            if name.chars().count() > 64 {
                return Err(Error::config(
                    &setting(name),
                    "is longer than 64 characters, which the counter table keeps: give the series a shorter name",
                ));
            }
            series.check(&setting(name))?;
            if let Some((other, earlier)) = seen
                .iter()
                .find(|(_, earlier)| earlier.alike() == series.alike())
            {
                return Err(Error::config(
                    &setting(name),
                    format!(
                        "is `{}` and {} is `{}`, so they'd give one number twice: give each series a prefix of its own, such as CN- for credit notes",
                        series.pattern,
                        setting(other),
                        earlier.pattern
                    ),
                ));
            }
            seen.push((name, series));
        }
        Ok(())
    }

    /// The series called `name`.
    pub(crate) fn get(&self, name: &str) -> Result<&Series, Error> {
        self.series.get(name).ok_or_else(|| {
            Error::config(
                &format!("The series `{name}`"),
                format!(
                    "isn't one the application numbers in: give it to the provider, InvoicesServiceProvider::new().series(\"{name}\", Series::new(\"..-{{number:5}}\")), or use one of {}",
                    self.series.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
                ),
            )
        })
    }
}

/// A number taken in a series.
#[derive(Debug)]
pub(crate) struct Taken {
    /// The counter row it was taken from.
    pub counter: i64,
    /// Its place in the period.
    pub sequence: i64,
    /// The document's issue date: `today`, or the series' last issue date, should a server
    /// whose clock is behind take the next number, so dates never go back in a series.
    pub date: Date,
    pub number: String,
}

/// The counter row of the series `name` for `organization` in `period`.
fn counter(name: &str, organization: i64, period: &str) -> db::Builder {
    db::table(COUNTERS).filter(
        col("series").eq(name) & col("organization_id").eq(organization) & col("period").eq(period),
    )
}

/// Make the counter row of the series `name` for `organization` and today's period, at 0, if
/// there's none, before the issuing transaction starts. Servers issuing the first number of a
/// period at once then find the row and take turns on its lock, where each inserting it would
/// deadlock on MySQL, on the gap that each one's update of no row locked. It commits at once, so
/// a checkout that rolls back doesn't take the row with it; inside a transaction of the
/// application's, it makes nothing, and [`take`] makes the row as before.
pub(crate) async fn prepare(name: &str, organization: Option<i64>) -> laravel::Result<()> {
    let numbering = laravel::resolve::<Numbering>().await?;
    // A series that isn't one fails the issue, which says why...
    let Ok(series) = numbering.get(name) else {
        return Ok(());
    };
    let today = laravel::now()
        .with_time_zone(InvoicesConfig::current().timezone()?)
        .date();
    let (organization, period) = (organization.unwrap_or(0), series.period(today));
    if counter(name, organization, &period).exists().await? {
        return Ok(());
    }
    let now = laravel::now().timestamp();
    // A transaction of its own, tried again should MySQL make it a deadlock's victim; inside one
    // of the application's, which may roll the row back, take() makes it...
    db::transaction_with_attempts(crate::models::ATTEMPTS, async |transaction| {
        if transaction.level() > 1 {
            return Ok(0);
        }
        db::table(COUNTERS)
            .insert_or_ignore(values! {
                series: name,
                organization_id: organization,
                period: period.as_str(),
                number: 0,
                // Before any issue date, so the first issue's date is its own...
                last_issued_on: laravel::time::civil::date(1970, 1, 1),
                created_at: now,
                updated_at: now,
            })
            .await
    })
    .await?;
    Ok(())
}

/// Take the next number of `series` for `organization` on `today`, in the caller's transaction.
pub(crate) async fn take(
    name: &str,
    series: &Series,
    organization: Option<i64>,
    today: Date,
) -> laravel::Result<Taken> {
    let period = series.period(today);
    let organization = organization.unwrap_or(0);
    let row = || counter(name, organization, &period);
    // The update that takes the number, and the row's lock until the transaction ends. A
    // server's date that's behind the series' last date is the series' last date...
    let now = laravel::now().timestamp();
    let take = values! {
        number: col("number") + 1,
        last_issued_on: db::raw!("CASE WHEN last_issued_on < {today} THEN {today} ELSE last_issued_on END"),
        updated_at: now,
    };
    let mut taken = row().update(take.clone()).await?;
    if taken == 0 {
        // The first of its period: the row starts at 1, unless another server's insert got
        // there first, when this one takes the next number after it...
        let first = values! {
            series: name,
            organization_id: organization,
            period: period.as_str(),
            number: 1,
            last_issued_on: today,
            created_at: now,
            updated_at: now,
        };
        match db::transaction(async |_| db::table(COUNTERS).insert(first.clone()).await).await {
            Ok(_) => taken = 1,
            Err(error) if db::is_unique_violation(&error) => taken = row().update(take).await?,
            Err(error) => return Err(error),
        }
    }
    if taken != 1 {
        return Err(laravel::Error::msg(format!(
            "the {name} counter for {period} couldn't be taken: {taken} rows matched"
        )));
    }
    let (counter, sequence, date) = row()
        .select(["id", "number", "last_issued_on"])
        .first::<(i64, i64, Date)>()
        .await?
        .ok_or_else(|| laravel::Error::msg(format!("the {name} counter for {period} is gone")))?;
    Ok(Taken {
        counter,
        sequence,
        date,
        number: series.format(date, sequence),
    })
}

#[cfg(test)]
mod tests {
    use laravel::time::civil::date;

    use super::*;

    #[test]
    fn patterns_number_documents_by_their_date_and_count() {
        let on = date(2026, 3, 9);
        assert_eq!(
            Series::new("INV-{year}-{number:5}").format(on, 42),
            "INV-2026-00042"
        );
        assert_eq!(
            Series::new("{year}{month}{number:3}").format(on, 7),
            "202603007"
        );
        assert_eq!(Series::new("F{number}").format(on, 123_456), "F123456");
        assert_eq!(Series::new("A-{number:2}").format(on, 1234), "A-1234");
        assert_eq!(Series::new("{year}").period(on), "2026");
        assert_eq!(Series::new("{number}").reset(Reset::Never).period(on), "");
    }

    #[test]
    fn a_series_name_the_counter_table_cannot_hold_is_refused() {
        let numbering = |name: String| Numbering {
            series: BTreeMap::from([(name, Series::new("P-{year}-{number:5}"))]),
        };
        let refusal = numbering("p".repeat(65)).check().unwrap_err().to_string();
        assert!(refusal.contains("longer than 64 characters"));
        assert!(numbering("p".repeat(64)).check().is_ok());
    }

    #[test]
    fn a_pattern_that_could_repeat_a_number_is_refused_with_what_to_change() {
        let refusal = |series: Series| series.check("INVOICES_NUMBER").unwrap_err().to_string();
        assert!(refusal(Series::new("INV-{year}")).contains("add {number}"));
        assert!(
            refusal(Series::new("INV-{number:5}"))
                .contains("add {year}, or set INVOICES_RESET=never")
        );
        assert!(refusal(Series::new("INV-{yaer}-{number}")).contains("`{yaer}` isn't a part"));
        assert!(refusal(Series::new("INV-{number:20}-{year}")).contains("isn't a part"));
        assert!(refusal(Series::new("INV-{year-{number}")).contains("isn't a part"));
        assert!(
            Series::new("INV-{number:5}")
                .reset(Reset::Never)
                .check("x")
                .is_ok()
        );
        assert!(Series::new("{year}/{month}/{number}").check("x").is_ok());
    }
}
